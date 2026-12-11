import type { MailboxScope } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { InboxErrors } from "@reloop/be-inbox/lib/errors";
import { simpleParser } from "mailparser";
import {
	listMailboxes,
	type MailboxRow,
	resolveMessage,
	resolveThread,
} from "./access";
import { fetchSource, getAttachment, getContents } from "./content";
import { doveadm } from "./doveadm";
import {
	parseAttachmentId,
	parseMessageId,
	toAttachmentId,
	toMessageId,
	toThreadId,
} from "./ids";
import {
	FOLDER,
	type IndexedMessage,
	invalidateIndex,
	loadIndex,
} from "./message-index";
import {
	isOutbound,
	labelsFor,
	messageItem,
	sendStatuses,
	threadItem,
	threadMessageItem,
} from "./serialize";
import {
	addFlags,
	applyThreadAction,
	deleteThread,
	expungeMessages,
	filterThreads,
	findThread,
	labelKeyword,
	loadThreads,
	moveMessages,
	removeFlags,
	type ThreadAction,
	type ThreadListOptions,
	type ThreadSummary,
} from "./threads";

/**
 * What the inbox routes call. Every function takes the caller's organization
 * and API key scope and checks them before reading or changing mail.
 */

// ─── Threads ─────────────────────────────────────────────────────────

export async function listThreads(
	organizationId: string,
	mailboxIds: string[] | undefined,
	options: ThreadListOptions & { limit: number; offset: number },
) {
	const boxes = await listMailboxes(organizationId, mailboxIds);
	const perBox = await Promise.all(
		boxes.map(async (box) => {
			const [threads, labels] = await Promise.all([
				loadThreads(box.id, box.email),
				labelsFor(box.id),
			]);
			return filterThreads(threads, options).map((t) => ({ t, box, labels }));
		}),
	);
	return perBox
		.flat()
		.sort(
			(a, b) =>
				Number(b.t.isPinned) - Number(a.t.isPinned) ||
				b.t.lastMessageAt.getTime() - a.t.lastMessageAt.getTime() ||
				(a.t.id < b.t.id ? -1 : 1),
		)
		.slice(options.offset, options.offset + options.limit)
		.map(({ t, box, labels }) => threadItem(t, box, labels));
}

/** A thread ID, or a message ID that stands for its conversation. */
async function loadThread(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<{ box: MailboxRow; thread: ThreadSummary }> {
	const byThread = await resolveThread(organizationId, id, scope);
	if (byThread) {
		const thread = await findThread(
			byThread.mailbox.id,
			byThread.mailbox.email,
			byThread.root,
		);
		if (thread) return { box: byThread.mailbox, thread };
	}
	const byMessage = await resolveMessage(organizationId, id, scope);
	if (byMessage) {
		const index = await loadIndex(byMessage.mailbox.email);
		const message = index.find((m) => m.guid === byMessage.guid);
		if (message) {
			const thread = await findThread(
				byMessage.mailbox.id,
				byMessage.mailbox.email,
				message.root,
			);
			if (thread) return { box: byMessage.mailbox, thread };
		}
	}
	throw InboxErrors.threadNotFound(id);
}

/** Throws 404 unless the conversation exists in the organization. */
export async function requireThread(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<void> {
	await loadThread(organizationId, scope, id);
}

export async function getThread(
	organizationId: string,
	scope: MailboxScope,
	id: string,
) {
	const { box, thread } = await loadThread(organizationId, scope, id);
	const [contents, labels, statuses] = await Promise.all([
		getContents(
			box.email,
			thread.messages.map((m) => m.guid),
		),
		labelsFor(box.id),
		sendStatuses(
			organizationId,
			thread.messages.map((m) => m.messageId ?? ""),
		),
	]);
	return {
		...threadItem(thread, box, labels),
		messages: thread.messages.map((m) =>
			threadMessageItem(
				m,
				box,
				contents.get(m.guid),
				thread.id,
				m.messageId ? statuses.get(m.messageId) : undefined,
			),
		),
	};
}

export type ThreadPatch = {
	isRead?: boolean;
	isStarred?: boolean;
	isImportant?: boolean;
	isPinned?: boolean;
	status?: "active" | "archived" | "closed" | "trash";
};

const STATUS_ACTION: Record<
	NonNullable<ThreadPatch["status"]>,
	ThreadAction
> = {
	active: "restore",
	archived: "archive",
	closed: "close",
	trash: "trash",
};

export async function updateThread(
	organizationId: string,
	scope: MailboxScope,
	id: string,
	patch: ThreadPatch,
): Promise<void> {
	const { box, thread } = await loadThread(organizationId, scope, id);
	const actions: ThreadAction[] = [];
	if (patch.isRead !== undefined)
		actions.push(patch.isRead ? "read" : "unread");
	if (patch.isStarred !== undefined)
		actions.push(patch.isStarred ? "star" : "unstar");
	if (patch.isImportant !== undefined)
		actions.push(patch.isImportant ? "important" : "unimportant");
	if (patch.isPinned !== undefined)
		actions.push(patch.isPinned ? "pin" : "unpin");
	if (patch.status) {
		if (thread.status === "closed" && patch.status !== "closed")
			actions.push("reopen");
		actions.push(STATUS_ACTION[patch.status]);
	}
	for (const action of actions) {
		// Each action works on fresh UIDs: a move changes them.
		const current =
			(await findThread(box.id, box.email, thread.root)) ?? thread;
		await applyThreadAction(box.email, current, action);
	}
}

export async function threadAction(
	organizationId: string,
	scope: MailboxScope,
	id: string,
	action: ThreadAction,
): Promise<void> {
	const { box, thread } = await loadThread(organizationId, scope, id);
	await applyThreadAction(box.email, thread, action);
}

export async function removeThread(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<void> {
	const { box, thread } = await loadThread(organizationId, scope, id);
	await deleteThread(box.email, thread);
}

export async function setThreadLabel(
	organizationId: string,
	scope: MailboxScope,
	threadId: string,
	labelId: string,
	assigned: boolean,
): Promise<{ box: MailboxRow; thread: ThreadSummary }> {
	const loaded = await loadThread(organizationId, scope, threadId);
	const keyword = labelKeyword(labelId);
	if (assigned)
		await addFlags(loaded.box.email, loaded.thread.messages, [keyword]);
	else await removeFlags(loaded.box.email, loaded.thread.messages, [keyword]);
	return loaded;
}

/** Thread IDs in a mailbox carrying a label. */
export async function threadIdsWithLabel(
	box: MailboxRow,
	labelId: string,
): Promise<string[]> {
	const threads = await loadThreads(box.id, box.email);
	return threads.filter((t) => t.labelIds.includes(labelId)).map((t) => t.id);
}

/** Label IDs on one thread. */
export async function threadLabelIds(
	organizationId: string,
	scope: MailboxScope,
	threadId: string,
): Promise<{ box: MailboxRow; labelIds: string[] }> {
	const { box, thread } = await loadThread(organizationId, scope, threadId);
	return { box, labelIds: thread.labelIds };
}

/** Removes a deleted label's keyword from every message carrying it. */
export async function clearLabel(
	box: MailboxRow,
	labelId: string,
): Promise<void> {
	const keyword = labelKeyword(labelId);
	const index = await loadIndex(box.email);
	const tagged = index.filter((m) => m.flags.includes(keyword));
	if (tagged.length) await removeFlags(box.email, tagged, [keyword]);
}

// ─── Messages ────────────────────────────────────────────────────────

const INCOMING_EXCLUDED = new Set<string>([FOLDER.sent, FOLDER.drafts]);

export async function listMessages(
	organizationId: string,
	mailboxIds: string[] | undefined,
	options: { q?: string; isSpam?: boolean; limit: number; offset: number },
) {
	const boxes = await listMailboxes(organizationId, mailboxIds);
	const q = options.q?.trim().toLowerCase();
	const candidates = (
		await Promise.all(
			boxes.map(async (box) =>
				(
					await loadIndex(box.email)
				)
					.filter((m) => !INCOMING_EXCLUDED.has(m.folder))
					.filter(
						(m) =>
							options.isSpam === undefined ||
							(m.folder === FOLDER.spam) === options.isSpam,
					)
					.filter(
						(m) =>
							!q ||
							m.subject?.toLowerCase().includes(q) ||
							m.snippet.toLowerCase().includes(q) ||
							m.from?.address.includes(q) ||
							m.from?.name?.toLowerCase().includes(q),
					)
					.map((m) => ({ m, box })),
			),
		)
	)
		.flat()
		.sort((a, b) => b.m.receivedAt.getTime() - a.m.receivedAt.getTime())
		.slice(options.offset, options.offset + options.limit);
	return renderMessages(candidates);
}

async function renderMessages(items: { m: IndexedMessage; box: MailboxRow }[]) {
	const byBox = new Map<string, { box: MailboxRow; guids: string[] }>();
	for (const { m, box } of items) {
		const entry = byBox.get(box.id) ?? { box, guids: [] };
		entry.guids.push(m.guid);
		byBox.set(box.id, entry);
	}
	const contents = new Map<string, Awaited<ReturnType<typeof getContents>>>();
	await Promise.all(
		[...byBox.values()].map(async ({ box, guids }) => {
			contents.set(box.id, await getContents(box.email, guids));
		}),
	);
	return items.map(({ m, box }) =>
		messageItem(
			m,
			box,
			contents.get(box.id)?.get(m.guid),
			toThreadId(box.id, m.root),
		),
	);
}

/** Locates a message; with several copies, prefers one outside Trash. */
async function loadMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<{
	box: MailboxRow;
	message: IndexedMessage;
	copies: IndexedMessage[];
}> {
	const ref = await resolveMessage(organizationId, id, scope);
	if (ref) {
		const copies = (await loadIndex(ref.mailbox.email)).filter(
			(m) => m.guid === ref.guid,
		);
		const message = copies.find((m) => m.folder !== FOLDER.trash) ?? copies[0];
		if (message) return { box: ref.mailbox, message, copies };
	}
	throw InboxErrors.messageNotFound(id);
}

export async function getMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
) {
	const { box, message } = await loadMessage(organizationId, scope, id);
	const [item] = await renderMessages([{ m: message, box }]);
	if (!item) throw InboxErrors.messageNotFound(id);
	return item;
}

export async function getMessages(
	organizationId: string,
	scope: MailboxScope,
	ids: string[],
) {
	const found: { m: IndexedMessage; box: MailboxRow }[] = [];
	for (const id of ids) {
		try {
			const { box, message } = await loadMessage(organizationId, scope, id);
			found.push({ m: message, box });
		} catch {
			// Unknown IDs are left out of batch results, as before.
		}
	}
	return renderMessages(found);
}

export async function getRawMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
) {
	const { box, message } = await loadMessage(organizationId, scope, id);
	const raw = await fetchSource(box.email, message.guid);
	if (raw === null) throw InboxErrors.messageNotFound(id);
	return { id, messageId: message.messageId, raw };
}

export type AttachmentInfo = {
	id: string;
	filename: string;
	contentType: string;
	size: number;
	storagePath: string;
	contentDisposition: string | null;
	contentId: string | null;
	createdAt: Date;
};

async function attachmentOf(
	box: MailboxRow,
	message: IndexedMessage,
	attachmentId: string,
): Promise<AttachmentInfo | null> {
	const ref = parseAttachmentId(attachmentId);
	if (!ref || ref.guid !== message.guid) return null;
	const content = (await getContents(box.email, [message.guid])).get(
		message.guid,
	);
	const meta = content?.attachments.find((a) => a.index === ref.index);
	if (!meta) return null;
	return {
		id: attachmentId,
		filename: meta.filename,
		contentType: meta.contentType,
		size: meta.size,
		storagePath: "",
		contentDisposition: meta.contentDisposition,
		contentId: meta.contentId,
		createdAt: message.receivedAt,
	};
}

export async function getMessageAttachmentInfo(
	organizationId: string,
	scope: MailboxScope,
	messageId: string,
	attachmentId: string,
): Promise<AttachmentInfo | null> {
	const { box, message } = await loadMessage(organizationId, scope, messageId);
	return attachmentOf(box, message, attachmentId);
}

/** Attachment of any message in a thread; returns the owning message's ID. */
export async function getThreadAttachmentInfo(
	organizationId: string,
	scope: MailboxScope,
	threadId: string,
	attachmentId: string,
): Promise<(AttachmentInfo & { messageId: string }) | null> {
	const ref = parseAttachmentId(attachmentId);
	if (!ref) return null;
	const { box, thread } = await loadThread(organizationId, scope, threadId);
	const message = thread.messages.find((m) => m.guid === ref.guid);
	if (!message) return null;
	const info = await attachmentOf(box, message, attachmentId);
	return info
		? { ...info, messageId: toMessageId(box.id, message.guid) }
		: null;
}

export async function getMessageAttachmentContent(
	organizationId: string,
	scope: MailboxScope,
	messageId: string,
	attachmentId: string,
) {
	const ref = parseAttachmentId(attachmentId);
	const { box, message } = await loadMessage(organizationId, scope, messageId);
	if (!ref || ref.guid !== message.guid) return null;
	return getAttachment(box.email, message.guid, ref.index);
}

export type MessagePatch = {
	isRead?: boolean;
	isStarred?: boolean;
	isSpam?: boolean;
};

export async function updateMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
	patch: MessagePatch,
): Promise<{ box: MailboxRow; message: IndexedMessage }> {
	const { box, copies } = await loadMessage(organizationId, scope, id);
	if (patch.isRead !== undefined) {
		await (patch.isRead ? addFlags : removeFlags)(box.email, copies, [
			"\\Seen",
		]);
	}
	if (patch.isStarred !== undefined) {
		await (patch.isStarred ? addFlags : removeFlags)(box.email, copies, [
			"\\Flagged",
		]);
	}
	if (patch.isSpam !== undefined) {
		const fresh = (await loadIndex(box.email)).filter((m) =>
			copies.some((c) => c.guid === m.guid),
		);
		const movable = fresh.filter(
			(m) => m.folder !== FOLDER.sent && m.folder !== FOLDER.drafts,
		);
		if (patch.isSpam) await moveMessages(box.email, movable, FOLDER.spam);
		else
			await moveMessages(
				box.email,
				movable.filter((m) => m.folder === FOLDER.spam),
				FOLDER.inbox,
			);
	}
	const after = (await loadIndex(box.email)).find((m) =>
		copies.some((c) => c.guid === m.guid),
	);
	return { box, message: after ?? (copies[0] as IndexedMessage) };
}

export async function deleteMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<void> {
	const { box, copies } = await loadMessage(organizationId, scope, id);
	await expungeMessages(box.email, copies);
}

// ─── Replies and forwards ────────────────────────────────────────────

export type ForwardAttachment = {
	content: string;
	filename: string;
	content_type: string;
	content_id?: string;
};

export type OriginalMessage = {
	mailboxId: string;
	mailboxEmail: string;
	outbound: boolean;
	fromEmail: string;
	fromName: string | null;
	replyTo: string | null;
	to: string[];
	cc: string[];
	subject: string | null;
	messageId: string | null;
	references: string[];
	threadId: string;
	date: Date;
	text: string | null;
	html: string | null;
	/** Base64 attachments to forward: all, none, or the given att_ IDs (inline images always). */
	forwardAttachments(
		selection: boolean | string[],
	): Promise<ForwardAttachment[]>;
};

/**
 * The message a reply or forward is based on, when `id` is a Dovecot message
 * ID; null for older IDs, which the callers still resolve from Postgres.
 */
export async function originalMessage(
	organizationId: string,
	scope: MailboxScope,
	id: string,
): Promise<OriginalMessage | null> {
	if (!parseMessageId(id)) return null;
	const { box, message } = await loadMessage(organizationId, scope, id);
	const content = (await getContents(box.email, [message.guid])).get(
		message.guid,
	);
	return {
		mailboxId: box.id,
		mailboxEmail: box.email,
		outbound: isOutbound(message, box),
		fromEmail: message.from?.address ?? "",
		fromName: message.from?.name ?? null,
		replyTo: content?.replyTo ?? null,
		to: message.to.map((a) => a.address),
		cc: message.cc.map((a) => a.address),
		subject: message.subject,
		messageId: message.messageId,
		references: message.references,
		threadId: toThreadId(box.id, message.root),
		date: message.date ?? message.receivedAt,
		text: content?.text ?? null,
		html: content?.html ?? null,
		async forwardAttachments(selection) {
			if (selection === false) return [];
			const source = await fetchSource(box.email, message.guid);
			if (!source) return [];
			const parsed = await simpleParser(source, { keepCidLinks: true });
			const html =
				typeof parsed.html === "string" ? parsed.html.toLowerCase() : "";
			const chosen = Array.isArray(selection) ? new Set(selection) : null;
			return parsed.attachments
				.filter((part, index) => {
					const cid = part.contentId?.replace(/^<|>$/g, "").toLowerCase();
					if (cid && html.includes(`cid:${cid}`)) return true;
					return !chosen || chosen.has(toAttachmentId(message.guid, index));
				})
				.map((part) => ({
					content: part.content.toString("base64"),
					filename: part.filename || "attachment",
					content_type: part.contentType || "application/octet-stream",
					...(part.contentId
						? { content_id: part.contentId.replace(/^<|>$/g, "") }
						: {}),
				}));
		},
	};
}

// ─── Mailbox lifecycle ───────────────────────────────────────────────

/**
 * Deletes everything Dovecot holds for a mailbox: messages, custom folders and
 * Sieve rules. Run before the mailbox row is deleted, so a later mailbox with
 * the same address (possibly another organization's) starts empty and never
 * inherits the old owner's filters.
 */
export async function purgeMailbox(email: string): Promise<void> {
	const folders = await doveadm("mailboxStatus", {
		user: email,
		field: ["messages"],
		mailboxMask: ["*"],
	});
	for (const folder of folders) {
		if (folder.mailbox && Number(folder.messages) > 0) {
			await doveadm("expunge", {
				user: email,
				query: ["mailbox", folder.mailbox, "all"],
			});
		}
	}
	const custom = folders
		.map((f) => f.mailbox ?? "")
		.filter((name) => name && name !== FOLDER.inbox);
	if (custom.length) {
		await doveadm("mailboxDelete", {
			user: email,
			mailbox: custom,
			recursive: true,
		});
	}
	const scripts = await doveadm("sieveList", { user: email });
	if (scripts.length) await doveadm("sieveDeactivate", { user: email });
	for (const script of scripts) {
		if (script.script) {
			await doveadm("sieveDelete", {
				user: email,
				scriptname: [script.script],
				ignoreActive: true,
			});
		}
	}
	invalidateIndex(email);
}

// ─── Sent log ────────────────────────────────────────────────────────

/**
 * Links email_log rows (the send log, which carries delivery status) to their
 * Dovecot conversation through the Message-ID their Sent copy shares, so a
 * reply shows up in its thread. Keyed by email_log ID.
 */
export async function sentThreadLinks(
	organizationId: string,
	sent: { id: string; fromEmail: string; rfcMessageId: string | null }[],
): Promise<Map<string, { threadId: string; isStarred: boolean }>> {
	const out = new Map<string, { threadId: string; isStarred: boolean }>();
	const withId = sent.filter((s) => s.rfcMessageId);
	if (withId.length === 0) return out;

	const senders = new Set(withId.map((s) => bareAddress(s.fromEmail)));
	const boxes = (await listMailboxes(organizationId, undefined)).filter((b) =>
		senders.has(b.email.toLowerCase()),
	);
	await Promise.all(
		boxes.map(async (box) => {
			const index = await loadIndex(box.email);
			const byMessageId = new Map<string, IndexedMessage>();
			const starredRoots = new Set<string>();
			for (const m of index) {
				if (m.messageId && m.folder === FOLDER.sent) {
					byMessageId.set(m.messageId, m);
				}
				if (m.flags.includes("\\Flagged")) starredRoots.add(m.root);
			}
			for (const s of withId) {
				if (bareAddress(s.fromEmail) !== box.email.toLowerCase()) continue;
				const m = byMessageId.get(s.rfcMessageId as string);
				if (!m) continue;
				out.set(s.id, {
					threadId: toThreadId(box.id, m.root),
					isStarred: starredRoots.has(m.root),
				});
			}
		}),
	);
	return out;
}

function bareAddress(value: string): string {
	const match = value.match(/<([^>]+)>/);
	return (match?.[1] ?? value).trim().toLowerCase();
}
