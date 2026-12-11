import { maybeForwardToDeliverabilityTester } from "@reloop/be-inbox/lib/deliverability-tester";
import { broadcastToOrg } from "@reloop/be-inbox/rooms/inbox.rooms";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { inboundEmail, mailbox } from "@reloop/db/schema";
import { eq } from "drizzle-orm";
import { log } from "evlog";
import type { MailboxRow } from "./access";
import { fetchSource, getContents } from "./content";
import { toMessageId, toThreadId } from "./ids";
import {
	FOLDER,
	type IndexedMessage,
	invalidateIndex,
	loadIndex,
} from "./message-index";
import { labelsFor, messageItem, threadItem } from "./serialize";
import { findThread } from "./threads";

/**
 * Mail events from Dovecot (reloop-events.lua). Dovecot holds the mail; this
 * turns its changes into what the rest of Reloop reacts to:
 *
 * - delivery (message_new): a metadata-only receipt row in inbound_email
 *   (billing, admin and domain stats count these), the
 *   inbox.inbound_received bus event (webhooks, automations, credits) and a
 *   websocket push to the dashboard;
 * - flag changes: `message_updated` on the websocket;
 * - moves, deletes and folder changes: `mailbox_changed`, so open views refetch.
 */

export type MailEvent = {
	type: string;
	mailbox?: string;
	uid?: number;
	uid_validity?: number;
	message_id?: string;
	flags?: string[];
	keywords?: string[];
};

export type MailEventBatch = { user: string; events: MailEvent[] };

async function mailboxByEmail(email: string): Promise<MailboxRow | null> {
	const row = await db.query.mailbox.findFirst({
		where: eq(mailbox.email, email.trim().toLowerCase()),
		columns: {
			id: true,
			email: true,
			organizationId: true,
			displayName: true,
			status: true,
		},
	});
	return row ?? null;
}

function findIndexed(
	index: IndexedMessage[],
	event: MailEvent,
): IndexedMessage | undefined {
	return index.find((m) => m.folder === event.mailbox && m.uid === event.uid);
}

async function onDelivered(
	box: MailboxRow,
	message: IndexedMessage,
): Promise<void> {
	const id = toMessageId(box.id, message.guid);
	const threadId = toThreadId(box.id, message.root);
	const isSpam = message.folder === FOLDER.spam;
	const content = (await getContents(box.email, [message.guid])).get(
		message.guid,
	);

	// Receipt only: the message itself stays in Dovecot. Idempotent, so a
	// repeated event never double-counts or re-fires webhooks.
	const inserted = await db
		.insert(inboundEmail)
		.values({
			id,
			mailboxId: box.id,
			organizationId: box.organizationId,
			fromEmail: message.from?.address ?? "",
			fromName: message.from?.name ?? null,
			toEmails: message.to.map((a) => a.address),
			ccEmails: message.cc.map((a) => a.address),
			subject: message.subject,
			snippet: message.snippet.slice(0, 300) || null,
			size: message.size,
			status: isSpam ? "spam" : "received",
			isSpam,
			spamScore: content?.spamScore ?? null,
			messageId: message.messageId,
			inReplyTo: message.inReplyTo,
			references: message.references,
			date: message.date,
		})
		.onConflictDoNothing()
		.returning({ id: inboundEmail.id });
	if (inserted.length === 0) return;

	await bus.publish(BusEvent.INBOUND_EMAIL_RECEIVED, {
		inboundEmailId: id,
		mailboxId: box.id,
		organizationId: box.organizationId,
		messageId: message.messageId ?? undefined,
		fromEmail: message.from?.address ?? "",
		fromName: message.from?.name ?? undefined,
		toEmails: message.to.map((a) => a.address),
		ccEmails: message.cc.length ? message.cc.map((a) => a.address) : undefined,
		subject: message.subject ?? "",
		threadId,
		hasAttachments: (content?.attachments.length ?? 0) > 0,
		isSpam,
	});

	try {
		const thread = await findThread(box.id, box.email, message.root);
		const labels = thread ? await labelsFor(box.id) : new Map();
		broadcastToOrg(
			box.organizationId,
			{
				type: "inbound_email_received",
				data: {
					email: messageItem(message, box, content, threadId),
					thread: thread ? threadItem(thread, box, labels) : null,
					mailboxId: box.id,
					threadId,
				},
			},
			box.id,
		);
	} catch (err) {
		log.warn("inbox", `Failed to broadcast delivery: ${String(err)}`);
	}

	const deliveredTo = content?.headers["delivered-to"];
	const recipients = [
		...message.to.map((a) => a.address),
		...message.cc.map((a) => a.address),
		...(deliveredTo ? [deliveredTo] : []),
	];
	void fetchSource(box.email, message.guid)
		.then((raw) =>
			raw ? maybeForwardToDeliverabilityTester(raw, recipients) : undefined,
		)
		.catch((err) =>
			log.warn("inbox", `Deliverability tester forward failed: ${String(err)}`),
		);
}

export async function handleMailEvents(batch: MailEventBatch): Promise<void> {
	const box = await mailboxByEmail(batch.user);
	if (!box) return;
	invalidateIndex(box.email);

	const delivered = batch.events.filter((e) => e.type === "message_new");
	const flagged = batch.events.filter(
		(e) => e.type === "flags_set" || e.type === "flags_clear",
	);
	const structural = batch.events.some((e) =>
		[
			"message_append",
			"message_expunge",
			"mailbox_create",
			"mailbox_delete",
			"mailbox_rename",
		].includes(e.type),
	);

	if (delivered.length || flagged.length) {
		const index = await loadIndex(box.email);
		for (const event of delivered) {
			const message = findIndexed(index, event);
			if (message) await onDelivered(box, message);
		}
		for (const event of flagged) {
			const message = findIndexed(index, event);
			if (!message) continue;
			broadcastToOrg(
				box.organizationId,
				{
					type: "message_updated",
					data: {
						id: toMessageId(box.id, message.guid),
						threadId: toThreadId(box.id, message.root),
						isRead: message.flags.includes("\\Seen"),
						isStarred: message.flags.includes("\\Flagged"),
					},
				},
				box.id,
			);
		}
	}

	if (structural) {
		broadcastToOrg(
			box.organizationId,
			{ type: "mailbox_changed", data: { mailboxId: box.id } },
			box.id,
		);
	}
}
