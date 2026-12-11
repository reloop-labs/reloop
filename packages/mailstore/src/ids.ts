/**
 * Public IDs for mail stored in Dovecot. They keep the prefixes the API has
 * always used and carry the mailbox, so a request can be checked against the
 * caller's organization before Dovecot is touched.
 *
 * - Message: `inb_<mailbox>_<guid>`. The guid is Dovecot's message GUID, which
 *   survives moves between folders.
 * - Thread: `thr_<mailbox>_<root>`. The root is the conversation's first
 *   Message-ID (base64url), so the ID never changes as replies arrive.
 *
 * `<mailbox>` is the mailbox ID without its `mbx_` prefix (lowercase cuid2).
 */

const MAILBOX_PREFIX = "mbx_";
const MESSAGE_RE = /^inb_([a-z0-9]{8,40})_([0-9a-f]{32})$/;
const THREAD_RE = /^thr_([a-z0-9]{8,40})_([A-Za-z0-9_-]{1,1400})$/;

export type MessageRef = { mailboxId: string; guid: string };
export type ThreadRef = { mailboxId: string; root: string };

function mailboxPart(mailboxId: string): string {
	return mailboxId.startsWith(MAILBOX_PREFIX)
		? mailboxId.slice(MAILBOX_PREFIX.length)
		: mailboxId;
}

export function toMessageId(mailboxId: string, guid: string): string {
	return `inb_${mailboxPart(mailboxId)}_${guid}`;
}

export function parseMessageId(id: string): MessageRef | null {
	const match = MESSAGE_RE.exec(id);
	if (!match?.[1] || !match[2]) return null;
	return { mailboxId: MAILBOX_PREFIX + match[1], guid: match[2] };
}

export function toThreadId(mailboxId: string, root: string): string {
	return `thr_${mailboxPart(mailboxId)}_${Buffer.from(root).toString("base64url")}`;
}

export function parseThreadId(id: string): ThreadRef | null {
	const match = THREAD_RE.exec(id);
	if (!match?.[1] || !match[2]) return null;
	const root = Buffer.from(match[2], "base64url").toString();
	if (!root || root.length > 1000) return null;
	return { mailboxId: MAILBOX_PREFIX + match[1], root };
}

/** Attachments: the message's GUID and the attachment's position in it. */
export function toAttachmentId(guid: string, index: number): string {
	return `att_${guid}_${index}`;
}

export function parseAttachmentId(
	id: string,
): { guid: string; index: number } | null {
	const match = /^att_([0-9a-f]{32})_(\d{1,4})$/.exec(id);
	return match?.[1] && match[2]
		? { guid: match[1], index: Number(match[2]) }
		: null;
}

const MESSAGE_ID_RE = /^<[^<>\s]{1,995}>$/;

/**
 * The root Message-ID named by a thread ID, safe to put in In-Reply-To and
 * References headers; null for anything else (including legacy thr_ IDs).
 */
export function threadRootMessageId(threadId: string): string | null {
	const root = parseThreadId(threadId)?.root;
	return root && MESSAGE_ID_RE.test(root) ? root : null;
}
