/**
 * One-time import of mail received before Dovecot became the mail store:
 * copies every legacy inbound_email row that kept its raw source into the
 * mailbox's Dovecot folder, with its read/star state, and files the mailbox's
 * own replies (email_log rows linked by thread_message) into Sent.
 *
 *   bun scripts/import-to-dovecot.ts            # dry run: counts only
 *   bun scripts/import-to-dovecot.ts --apply    # import
 *   bun scripts/import-to-dovecot.ts --apply --mailbox <mailbox id>
 *   bun scripts/import-to-dovecot.ts --dedupe-sent [--apply]
 *     removes copies earlier runs left (Sent copies before Message-IDs were
 *     compared bracketed; messages with no Message-ID); keeps the oldest.
 *
 * Safe to re-run: a message whose Message-ID is already in the mailbox is
 * skipped (one without a Message-ID would be copied again). Imports are
 * appends, not deliveries, so no webhook, automation or credit fires again.
 * Needs PG_URL, DOVEADM_URL and DOVEADM_API_KEY.
 */
import { db } from "@reloop/db/client";
import { inboundEmail, mailbox } from "@reloop/db/schema";
import { and, asc, eq, gt, isNotNull, not, sql } from "drizzle-orm";
import MailComposer from "nodemailer/lib/mail-composer";
import { mailstore } from "../src/lib/mailstore/doveadm";
import { FOLDER, loadIndex } from "../src/lib/mailstore/message-index";

const apply = process.argv.includes("--apply");
const dedupeSent = process.argv.includes("--dedupe-sent");
const mailboxArg = process.argv[process.argv.indexOf("--mailbox") + 1];
const onlyMailbox = process.argv.includes("--mailbox") ? mailboxArg : undefined;
const PAGE = 200;

function folderFor(
	row: { isSpam: boolean; status: string | null },
	threadStatus: string | undefined,
): string {
	if (row.isSpam || row.status === "spam") return FOLDER.spam;
	if (threadStatus === "trash") return FOLDER.trash;
	if (threadStatus === "archived" || threadStatus === "closed") {
		return FOLDER.archive;
	}
	return FOLDER.inbox;
}

let legacyThreads: boolean | undefined;
async function hasLegacyThreads(): Promise<boolean> {
	if (legacyThreads === undefined) {
		const { rows } = await db.execute<{ table: string | null }>(
			sql`select to_regclass('public.email_thread')::text as table`,
		);
		legacyThreads = Boolean(rows[0]?.table);
	}
	return legacyThreads;
}

async function importMailbox(box: { id: string; email: string }) {
	const index = await loadIndex(box.email);
	const known = new Set(index.map((m) => m.messageId).filter(Boolean));
	let imported = 0;
	let skipped = 0;
	let failed = 0;
	let cursor = "";

	for (;;) {
		const rows = await db
			.select({
				id: inboundEmail.id,
				rawMessage: inboundEmail.rawMessage,
				messageId: inboundEmail.messageId,
				isRead: inboundEmail.isRead,
				isStarred: inboundEmail.isStarred,
				isSpam: inboundEmail.isSpam,
				status: inboundEmail.status,
				threadId: inboundEmail.threadId,
			})
			.from(inboundEmail)
			.where(
				and(
					eq(inboundEmail.mailboxId, box.id),
					isNotNull(inboundEmail.rawMessage),
					// Skip delivery receipts written since Dovecot (inb_<mailbox>_<guid>);
					// legacy rows are inb_<cuid>.
					not(sql`${inboundEmail.id} ~ '^inb_[a-z0-9]+_[0-9a-f]{32}$'`),
					gt(inboundEmail.id, cursor),
				),
			)
			.orderBy(asc(inboundEmail.id))
			.limit(PAGE);
		if (rows.length === 0) break;
		cursor = rows[rows.length - 1]?.id ?? cursor;

		const threadIds = [
			...new Set(rows.map((r) => r.threadId).filter((t) => t !== null)),
		];
		const threads =
			threadIds.length && (await hasLegacyThreads())
				? (
						await db.execute<{ id: string; status: string }>(
							sql`select id, status from email_thread where id in ${threadIds}`,
						)
					).rows
				: [];
		const statusByThread = new Map(threads.map((t) => [t.id, t.status]));

		for (const row of rows) {
			if (!row.rawMessage || (row.messageId && known.has(row.messageId))) {
				skipped++;
				continue;
			}
			const folder = folderFor(
				row,
				row.threadId ? statusByThread.get(row.threadId) : undefined,
			);
			const flags = [
				...(row.isRead ? ["\\Seen"] : []),
				...(row.isStarred ? ["\\Flagged"] : []),
			];
			if (apply) {
				try {
					await mailstore.save(box.email, folder, row.rawMessage, flags);
				} catch (err) {
					// One bad message must not stop the rest; a re-run retries it.
					failed++;
					console.error(
						`${box.email}: ${row.id} (${row.rawMessage.length} chars) not imported: ${String(err)}`,
					);
					continue;
				}
			}
			if (row.messageId) known.add(row.messageId);
			imported++;
		}
	}
	const sent = await importSent(box, known);
	console.log(
		`${box.email}: ${apply ? "imported" : "would import"} ${imported} received, ${sent.imported} sent; skipped ${skipped + sent.skipped}; failed ${failed + sent.failed}`,
	);
	if (failed + sent.failed > 0) process.exitCode = 1;
}

type LegacySend = {
	id: string;
	from_email: string;
	from_name: string | null;
	to_emails: string[];
	cc_emails: string[] | null;
	bcc_emails: string[] | null;
	reply_to: string | null;
	subject: string;
	text_body: string | null;
	html_body: string | null;
	created_at: Date;
	rfc822_message_id: string | null;
	in_reply_to: string | null;
};

/** The mailbox's replies from before Dovecot, rebuilt from the send log. */
async function importSent(
	box: { id: string; email: string },
	known: Set<string | null>,
): Promise<{ imported: number; skipped: number; failed: number }> {
	if (!(await hasLegacyThreads()))
		return { imported: 0, skipped: 0, failed: 0 };
	const { rows } = await db.execute<LegacySend>(sql`
		select distinct on (e.id) e.id, e.from_email, e.from_name, e.to_emails,
			e.cc_emails, e.bcc_emails, e.reply_to, e.subject, e.text_body,
			e.html_body, e.created_at at time zone 'UTC' as created_at,
			tm.rfc822_message_id, tm.in_reply_to
		from thread_message tm
		join email_thread t on t.id = tm.thread_id
		join email_log e on e.id = tm.email_log_id
		where t.mailbox_id = ${box.id} and tm.direction = 'outbound'
		order by e.id`);

	let imported = 0;
	let skipped = 0;
	let failed = 0;
	const domain = box.email.split("@")[1] ?? "reloop.invalid";
	for (const row of rows) {
		// Stable across re-runs, so a second run skips what the first filed.
		// Bracketed as in the saved header (legacy rows store bare IDs).
		const raw = row.rfc822_message_id ?? `${row.id}@${domain}`;
		const messageId = raw.startsWith("<") ? raw : `<${raw}>`;
		if (known.has(messageId)) {
			skipped++;
			continue;
		}
		if (apply) {
			const node = new MailComposer({
				from: row.from_name
					? { name: row.from_name, address: row.from_email }
					: row.from_email,
				to: row.to_emails,
				cc: row.cc_emails ?? undefined,
				bcc: row.bcc_emails ?? undefined,
				replyTo: row.reply_to ?? undefined,
				subject: row.subject,
				text: row.text_body ?? undefined,
				html: row.html_body ?? undefined,
				messageId,
				inReplyTo: row.in_reply_to ?? undefined,
				references: row.in_reply_to ?? undefined,
				date: new Date(row.created_at),
			}).compile();
			// The sender's own copy keeps Bcc, as Sent copies do.
			Object.assign(node, { keepBcc: true });
			const source = await node.build();
			try {
				await mailstore.save(box.email, FOLDER.sent, source.toString(), [
					"\\Seen",
				]);
			} catch (err) {
				failed++;
				console.error(
					`${box.email}: sent ${row.id} (${source.length} bytes) not imported: ${String(err)}`,
				);
				continue;
			}
		}
		known.add(messageId);
		imported++;
	}
	return { imported, skipped, failed };
}

const boxes = await db
	.select({ id: mailbox.id, email: mailbox.email })
	.from(mailbox)
	.where(onlyMailbox ? eq(mailbox.id, onlyMailbox) : undefined);

/**
 * Removes copies left by earlier runs, keeping the oldest: imported Sent
 * copies (Message-ID <eml_...>), and messages with no Message-ID, which a
 * re-run could not recognise (same folder, date, sender, subject and size).
 */
async function removeDuplicateSent(box: { email: string }) {
	const groups = new Map<string, { folder: string; uids: number[] }>();
	for (const m of await loadIndex(box.email)) {
		let key: string | null = null;
		if (m.folder === FOLDER.sent && m.messageId?.startsWith("<eml_")) {
			key = `${m.folder}\n${m.messageId}`;
		} else if (!m.messageId) {
			key = [
				m.folder,
				m.date?.toISOString(),
				m.from?.address,
				m.subject,
				m.size,
			].join("\n");
		}
		if (!key) continue;
		const group = groups.get(key) ?? { folder: m.folder, uids: [] };
		group.uids.push(m.uid);
		groups.set(key, group);
	}
	const extra = new Map<string, number[]>();
	for (const { folder, uids } of groups.values()) {
		const rest = uids.sort((a, b) => a - b).slice(1);
		if (rest.length) extra.set(folder, [...(extra.get(folder) ?? []), ...rest]);
	}
	let removed = 0;
	for (const [folder, uids] of extra) {
		if (apply) {
			await mailstore.call("expunge", {
				user: box.email,
				query: ["mailbox", folder, "uid", uids.join(",")],
			});
		}
		removed += uids.length;
	}
	console.log(
		`${box.email}: ${apply ? "removed" : "would remove"} ${removed} duplicate copies`,
	);
}

for (const box of boxes) {
	try {
		if (dedupeSent) await removeDuplicateSent(box);
		else await importMailbox(box);
	} catch (err) {
		console.error(`${box.email}: failed: ${String(err)}`);
		process.exitCode = 1;
	}
}
if (!apply) console.log("Dry run. Pass --apply to change anything.");
process.exit();
