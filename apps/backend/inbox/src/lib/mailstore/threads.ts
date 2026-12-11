import { doveadm } from "./doveadm";
import { toThreadId } from "./ids";
import {
	FOLDER,
	type IndexedMessage,
	invalidateIndex,
	KEYWORD,
	loadIndex,
} from "./message-index";

/**
 * Conversations over the Dovecot index. A thread is every message sharing a
 * root Message-ID, across folders (so replies in Sent sit with the messages
 * they answer). Its status comes from where its messages are: any in INBOX
 * makes it active, otherwise Archive, Trash, then Junk.
 */

export type ThreadStatus = "active" | "archived" | "closed" | "trash" | "spam";

export type ThreadSummary = {
	id: string;
	root: string;
	mailboxId: string;
	subject: string | null;
	lastMessagePreview: string | null;
	lastMessageAt: Date;
	createdAt: Date;
	status: ThreadStatus;
	messageCount: number;
	participants: string[];
	isRead: boolean;
	isStarred: boolean;
	isImportant: boolean;
	isPinned: boolean;
	/** Label IDs (lbl_...) from $Label_ keywords. */
	labelIds: string[];
	messages: IndexedMessage[];
};

export type ThreadFolder =
	| "inbox"
	| "archive"
	| "archived"
	| "trash"
	| "spam"
	| "sent"
	| "starred";

export type ThreadListOptions = {
	folder?: string;
	q?: string;
	isPinned?: boolean;
	filter?: "primary" | "alerts" | "person" | "tag";
};

const has = (m: IndexedMessage, flag: string): boolean =>
	m.flags.includes(flag);
const isOutgoing = (m: IndexedMessage): boolean =>
	m.folder === FOLDER.sent || m.folder === FOLDER.drafts;

export function labelKeyword(labelId: string): string {
	return KEYWORD.labelPrefix + labelId.replace(/^lbl_/, "");
}

function statusOf(messages: IndexedMessage[]): ThreadStatus {
	const folders = new Set(messages.map((m) => m.folder));
	if (folders.has(FOLDER.inbox)) return "active";
	if (folders.has(FOLDER.archive)) {
		return messages.some((m) => has(m, KEYWORD.closed)) ? "closed" : "archived";
	}
	if (folders.has(FOLDER.trash)) return "trash";
	if (folders.has(FOLDER.spam)) return "spam";
	// Custom folders count as active; a conversation only in Sent too.
	return "active";
}

function summarize(
	mailboxId: string,
	mailboxEmail: string,
	root: string,
	messages: IndexedMessage[],
): ThreadSummary {
	const sorted = [...messages].sort(
		(a, b) => a.receivedAt.getTime() - b.receivedAt.getTime(),
	);
	const first = sorted[0] as IndexedMessage;
	const last = sorted[sorted.length - 1] as IndexedMessage;
	const participants = new Set<string>();
	for (const m of sorted) {
		for (const a of [m.from, ...m.to, ...m.cc]) {
			if (a && a.address !== mailboxEmail) participants.add(a.address);
		}
	}
	const incoming = sorted.filter((m) => !isOutgoing(m));
	const labelIds = new Set<string>();
	for (const m of sorted) {
		for (const flag of m.flags) {
			if (flag.startsWith(KEYWORD.labelPrefix)) {
				labelIds.add(`lbl_${flag.slice(KEYWORD.labelPrefix.length)}`);
			}
		}
	}
	return {
		id: toThreadId(mailboxId, root),
		root,
		mailboxId,
		subject: first.subject,
		lastMessagePreview: last.snippet || null,
		lastMessageAt: last.receivedAt,
		createdAt: first.receivedAt,
		status: statusOf(sorted),
		messageCount: sorted.length,
		participants: [...participants],
		isRead: incoming.every((m) => has(m, "\\Seen")),
		isStarred: sorted.some((m) => has(m, "\\Flagged")),
		isImportant: sorted.some((m) => has(m, KEYWORD.important)),
		isPinned: sorted.some((m) => has(m, KEYWORD.pinned)),
		labelIds: [...labelIds],
		messages: sorted,
	};
}

/** Every conversation in the mailbox (drafts excluded). */
export async function loadThreads(
	mailboxId: string,
	email: string,
): Promise<ThreadSummary[]> {
	const index = await loadIndex(email);
	const groups = new Map<string, IndexedMessage[]>();
	for (const m of index) {
		if (m.folder === FOLDER.drafts) continue;
		const group = groups.get(m.root);
		if (group) group.push(m);
		else groups.set(m.root, [m]);
	}
	return [...groups].map(([root, messages]) =>
		summarize(mailboxId, email, root, messages),
	);
}

function inFolder(thread: ThreadSummary, folder: string | undefined): boolean {
	const folders = new Set(thread.messages.map((m) => m.folder));
	switch (folder) {
		// As before Dovecot: every active conversation, including ones that so
		// far only have sent messages.
		case "inbox":
			return thread.status === "active";
		case "archive":
		case "archived":
			return thread.status === "archived" || thread.status === "closed";
		case "trash":
			return folders.has(FOLDER.trash);
		case "spam":
			return folders.has(FOLDER.spam);
		case "sent":
			return folders.has(FOLDER.sent);
		case "starred":
			return (
				thread.isStarred &&
				thread.status !== "trash" &&
				thread.status !== "spam"
			);
		default:
			return thread.status !== "spam";
	}
}

function matches(thread: ThreadSummary, q: string): boolean {
	const term = q.toLowerCase();
	return thread.messages.some(
		(m) =>
			m.subject?.toLowerCase().includes(term) ||
			m.snippet.toLowerCase().includes(term) ||
			m.from?.address.includes(term) ||
			m.from?.name?.toLowerCase().includes(term),
	);
}

export function filterThreads(
	threads: ThreadSummary[],
	options: ThreadListOptions,
): ThreadSummary[] {
	const q = options.q?.trim();
	return threads
		.filter((t) => inFolder(t, options.folder))
		.filter(
			(t) => options.isPinned === undefined || t.isPinned === options.isPinned,
		)
		.filter((t) => options.filter !== "alerts" || t.isImportant)
		.filter((t) => options.filter !== "tag" || t.labelIds.length > 0)
		.filter((t) => !q || matches(t, q))
		.sort(
			(a, b) =>
				Number(b.isPinned) - Number(a.isPinned) ||
				b.lastMessageAt.getTime() - a.lastMessageAt.getTime() ||
				(a.id < b.id ? -1 : 1),
		);
}

export async function findThread(
	mailboxId: string,
	email: string,
	root: string,
): Promise<ThreadSummary | null> {
	const index = await loadIndex(email);
	const messages = index.filter(
		(m) => m.root === root && m.folder !== FOLDER.drafts,
	);
	return messages.length ? summarize(mailboxId, email, root, messages) : null;
}

// ─── Changes ─────────────────────────────────────────────────────────

/** Groups messages by folder so each doveadm call names its mailbox. */
function byFolder(messages: IndexedMessage[]): Map<string, IndexedMessage[]> {
	const out = new Map<string, IndexedMessage[]>();
	for (const m of messages) {
		const list = out.get(m.folder);
		if (list) list.push(m);
		else out.set(m.folder, [m]);
	}
	return out;
}

function uidQuery(folder: string, messages: IndexedMessage[]): string[] {
	return ["mailbox", folder, "uid", messages.map((m) => m.uid).join(",")];
}

export async function addFlags(
	email: string,
	messages: IndexedMessage[],
	flags: string[],
): Promise<void> {
	for (const [folder, list] of byFolder(messages)) {
		await doveadm("flagsAdd", {
			user: email,
			flag: flags,
			query: uidQuery(folder, list),
		});
	}
	invalidateIndex(email);
}

export async function removeFlags(
	email: string,
	messages: IndexedMessage[],
	flags: string[],
): Promise<void> {
	for (const [folder, list] of byFolder(messages)) {
		await doveadm("flagsRemove", {
			user: email,
			flag: flags,
			query: uidQuery(folder, list),
		});
	}
	invalidateIndex(email);
}

export async function moveMessages(
	email: string,
	messages: IndexedMessage[],
	destination: string,
): Promise<void> {
	for (const [folder, list] of byFolder(messages)) {
		if (folder === destination) continue;
		await doveadm("move", {
			user: email,
			destinationMailbox: destination,
			query: uidQuery(folder, list),
		});
	}
	invalidateIndex(email);
}

export async function expungeMessages(
	email: string,
	messages: IndexedMessage[],
): Promise<void> {
	for (const [folder, list] of byFolder(messages)) {
		await doveadm("expunge", { user: email, query: uidQuery(folder, list) });
	}
	invalidateIndex(email);
}

export type ThreadAction =
	| "archive"
	| "unarchive"
	| "trash"
	| "restore"
	| "star"
	| "unstar"
	| "read"
	| "unread"
	| "important"
	| "unimportant"
	| "spam"
	| "unspam"
	| "pin"
	| "unpin"
	| "close"
	| "reopen";

/** Applies a dashboard/API thread action to the conversation's messages. */
export async function applyThreadAction(
	email: string,
	thread: ThreadSummary,
	action: ThreadAction,
): Promise<void> {
	const all = thread.messages;
	const incoming = all.filter((m) => !isOutgoing(m));
	const where = (...folders: string[]) =>
		incoming.filter((m) => folders.includes(m.folder));
	switch (action) {
		case "archive":
			return moveMessages(
				email,
				where(FOLDER.inbox, FOLDER.spam),
				FOLDER.archive,
			);
		case "close":
			await addFlags(email, all, [KEYWORD.closed]);
			return moveMessages(
				email,
				where(FOLDER.inbox, FOLDER.spam),
				FOLDER.archive,
			);
		case "reopen":
			await removeFlags(email, all, [KEYWORD.closed]);
			return moveMessages(
				email,
				where(FOLDER.archive, FOLDER.trash, FOLDER.spam),
				FOLDER.inbox,
			);
		case "unarchive":
		case "restore":
			return moveMessages(
				email,
				where(FOLDER.archive, FOLDER.trash, FOLDER.spam),
				FOLDER.inbox,
			);
		case "trash":
			return moveMessages(email, incoming, FOLDER.trash);
		case "spam":
			return moveMessages(email, incoming, FOLDER.spam);
		case "unspam":
			return moveMessages(email, where(FOLDER.spam), FOLDER.inbox);
		case "read":
			return addFlags(email, all, ["\\Seen"]);
		case "unread":
			return removeFlags(email, all, ["\\Seen"]);
		case "star": {
			const latest = incoming[incoming.length - 1] ?? all[all.length - 1];
			return latest ? addFlags(email, [latest], ["\\Flagged"]) : undefined;
		}
		case "unstar":
			return removeFlags(email, all, ["\\Flagged"]);
		case "important":
			return addFlags(email, all, [KEYWORD.important]);
		case "unimportant":
			return removeFlags(email, all, [KEYWORD.important]);
		case "pin":
			return addFlags(email, all, [KEYWORD.pinned]);
		case "unpin":
			return removeFlags(email, all, [KEYWORD.pinned]);
	}
}

export async function deleteThread(
	email: string,
	thread: ThreadSummary,
): Promise<void> {
	await expungeMessages(email, thread.messages);
}
