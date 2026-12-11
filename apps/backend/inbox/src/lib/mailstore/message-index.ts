import { simpleParser } from "mailparser";
import { doveadm } from "./doveadm";

/**
 * A light index of every message in a mailbox, built from Dovecot: enough to
 * list folders, group conversations and page through them without reading
 * message bodies. Rebuilt only when a folder changes (its HIGHESTMODSEQ), and
 * headers are parsed once per message: Dovecot messages are immutable, so
 * they are cached by GUID.
 */

export const FOLDER = {
	inbox: "INBOX",
	archive: "Archive",
	trash: "Trash",
	spam: "Junk",
	sent: "Sent",
	drafts: "Drafts",
} as const;

/** Keywords Reloop sets on messages (IMAP keywords are visible to mail apps). */
export const KEYWORD = {
	important: "$Important",
	pinned: "$Pinned",
	closed: "$Closed",
	labelPrefix: "$Label_",
} as const;

export type Address = { address: string; name: string | null };

export type MessageHeaders = {
	messageId: string | null;
	inReplyTo: string | null;
	references: string[];
	subject: string | null;
	from: Address | null;
	to: Address[];
	cc: Address[];
	date: Date | null;
	snippet: string;
};

export type IndexedMessage = MessageHeaders & {
	guid: string;
	folder: string;
	uid: number;
	flags: string[];
	receivedAt: Date;
	size: number;
	/** Conversation key: the first Message-ID of the thread. */
	root: string;
};

const HEADER_FIELDS = [
	"message-id",
	"in-reply-to",
	"references",
	"subject",
	"from",
	"to",
	"cc",
	"date",
] as const;

const MAX_INDEXES = 200;
const MAX_HEADERS = 100_000;

type CachedIndex = { stateKey: string; messages: IndexedMessage[] };

const indexes = new Map<string, CachedIndex>();
const inflight = new Map<string, Promise<IndexedMessage[]>>();
const headerCache = new Map<string, MessageHeaders>();

function remember<K, V>(map: Map<K, V>, key: K, value: V, max: number): void {
	map.delete(key);
	map.set(key, value);
	if (map.size > max) {
		const oldest = map.keys().next().value;
		if (oldest !== undefined) map.delete(oldest);
	}
}

export function threadRoot(guid: string, headers: MessageHeaders): string {
	return (
		headers.references[0] ??
		headers.inReplyTo ??
		headers.messageId ??
		`guid:${guid}`
	);
}

function addresses(
	value:
		| { value: { address?: string; name?: string }[] }
		| { value: { address?: string; name?: string }[] }[]
		| undefined,
): Address[] {
	if (!value) return [];
	const groups = Array.isArray(value) ? value : [value];
	return groups.flatMap((group) =>
		group.value
			.filter((a) => a.address)
			.map((a) => ({
				address: (a.address ?? "").toLowerCase(),
				name: a.name || null,
			})),
	);
}

/** Parses the few header fields doveadm returned, decoding RFC 2047 words. */
async function parseHeaders(
	row: Record<string, string>,
): Promise<MessageHeaders> {
	const block = HEADER_FIELDS.map((name) => {
		const value = row[`hdr.${name}`];
		return value ? `${name}: ${value.replace(/\r?\n/g, "\r\n ")}\r\n` : "";
	}).join("");
	const parsed = await simpleParser(Buffer.from(`${block}\r\n`), {
		skipHtmlToText: true,
		skipTextToHtml: true,
		skipImageLinks: true,
		skipTextLinks: true,
	});
	const references = Array.isArray(parsed.references)
		? parsed.references
		: parsed.references
			? [parsed.references]
			: [];
	return {
		messageId: parsed.messageId ?? null,
		inReplyTo: parsed.inReplyTo ?? null,
		references,
		subject: parsed.subject ?? null,
		from: addresses(parsed.from)[0] ?? null,
		to: addresses(parsed.to),
		cc: addresses(parsed.cc),
		date: row["hdr.date"] && parsed.date ? parsed.date : null,
		snippet: (row["body.snippet"] ?? "").slice(0, 300),
	};
}

async function stateKey(email: string): Promise<string> {
	const rows = await doveadm("mailboxStatus", {
		user: email,
		field: ["uidvalidity", "highestmodseq", "messages"],
		mailboxMask: ["*"],
	});
	return rows
		.map(
			(r) => `${r.mailbox}:${r.uidvalidity}:${r.highestmodseq}:${r.messages}`,
		)
		.sort()
		.join("|");
}

async function build(email: string, key: string): Promise<IndexedMessage[]> {
	const rows = await doveadm("fetch", {
		user: email,
		field: ["guid", "mailbox", "uid", "flags", "date.received", "size.virtual"],
		query: ["all"],
	});

	// Headers for messages seen for the first time, fetched per folder by UID.
	const missing = new Map<string, number[]>();
	for (const row of rows) {
		if (!row.guid || headerCache.has(row.guid)) continue;
		const uids = missing.get(row.mailbox ?? "") ?? [];
		uids.push(Number(row.uid));
		missing.set(row.mailbox ?? "", uids);
	}
	for (const [folder, uids] of missing) {
		for (let i = 0; i < uids.length; i += 500) {
			const headerRows = await doveadm("fetch", {
				user: email,
				field: [
					"guid",
					"body.snippet",
					...HEADER_FIELDS.map((name) => `hdr.${name}`),
				],
				query: ["mailbox", folder, "uid", uids.slice(i, i + 500).join(",")],
			});
			for (const row of headerRows) {
				if (row.guid && !headerCache.has(row.guid)) {
					remember(headerCache, row.guid, await parseHeaders(row), MAX_HEADERS);
				}
			}
		}
	}

	const messages: IndexedMessage[] = [];
	for (const row of rows) {
		const headers = row.guid ? headerCache.get(row.guid) : undefined;
		if (!row.guid || !row.mailbox || !headers) continue;
		// Dovecot's received date, or the Date header when earlier: mail
		// imported later keeps its place, and a future Date can't pin a message
		// to the top.
		const received = new Date(`${row["date.received"]?.replace(" ", "T")}Z`);
		const receivedAt =
			headers.date && headers.date < received ? headers.date : received;
		messages.push({
			...headers,
			guid: row.guid,
			folder: row.mailbox,
			uid: Number(row.uid),
			flags: (row.flags ?? "").split(" ").filter((f) => f && f !== "\\Recent"),
			receivedAt,
			size: Number(row["size.virtual"] ?? 0),
			root: threadRoot(row.guid, headers),
		});
	}
	remember(indexes, email, { stateKey: key, messages }, MAX_INDEXES);
	return messages;
}

/** Every message in the mailbox, across all folders. */
export async function loadIndex(email: string): Promise<IndexedMessage[]> {
	const key = await stateKey(email);
	const cached = indexes.get(email);
	if (cached?.stateKey === key) return cached.messages;

	const pending = inflight.get(email);
	if (pending) return pending;
	const promise = build(email, key).finally(() => inflight.delete(email));
	inflight.set(email, promise);
	return promise;
}

/** Drops the cached index, e.g. right after this service changed the mailbox. */
export function invalidateIndex(email: string): void {
	indexes.delete(email);
}
