import { type ParsedMail, simpleParser } from "mailparser";
import { doveadm } from "./doveadm";

/**
 * Full message content (bodies, attachments, headers), parsed from the source
 * Dovecot stores. Parsed messages are cached by GUID without attachment bytes;
 * attachment downloads re-read the source.
 */

export type AttachmentMeta = {
	index: number;
	filename: string;
	contentType: string;
	size: number;
	contentDisposition: string | null;
	contentId: string | null;
};

export type MessageContent = {
	text: string | null;
	html: string | null;
	replyTo: string | null;
	bcc: string[];
	headers: Record<string, string>;
	spamScore: number | null;
	attachments: AttachmentMeta[];
};

const MAX_CACHED = 500;
const cache = new Map<string, MessageContent>();

const GUID_RE = /^[0-9a-f]{32}$/;

/** The raw RFC 5322 source, or null when the message does not exist. */
export async function fetchSource(
	email: string,
	guid: string,
): Promise<string | null> {
	if (!GUID_RE.test(guid)) return null;
	const rows = await doveadm("fetch", {
		user: email,
		field: ["text"],
		query: ["guid", guid],
	});
	return rows[0]?.text ?? null;
}

function headerValue(value: unknown): string {
	if (typeof value === "string") return value;
	if (value instanceof Date) return value.toISOString();
	if (value && typeof value === "object" && "text" in value) {
		return String((value as { text: unknown }).text);
	}
	if (Array.isArray(value)) return value.map(headerValue).join(", ");
	if (value && typeof value === "object" && "value" in value) {
		return String((value as { value: unknown }).value);
	}
	return String(value ?? "");
}

function attachmentsOf(parsed: ParsedMail): AttachmentMeta[] {
	return parsed.attachments.map((a, index) => ({
		index,
		filename: a.filename ?? `attachment-${index + 1}`,
		contentType: a.contentType || "application/octet-stream",
		size: a.size,
		contentDisposition: a.contentDisposition ?? null,
		contentId: a.cid ?? null,
	}));
}

export async function parseSource(source: string): Promise<ParsedMail> {
	return simpleParser(source, { skipImageLinks: true, skipTextLinks: true });
}

export async function getContent(
	email: string,
	guid: string,
): Promise<MessageContent | null> {
	const hit = cache.get(guid);
	if (hit) return hit;

	const source = await fetchSource(email, guid);
	if (source === null) return null;
	const parsed = await parseSource(source);

	const headers: Record<string, string> = {};
	for (const [key, value] of parsed.headers) headers[key] = headerValue(value);
	const score = Number.parseFloat(headers["x-spam-score"] ?? "");
	const bcc = parsed.bcc
		? (Array.isArray(parsed.bcc) ? parsed.bcc : [parsed.bcc]).flatMap((g) =>
				g.value.map((a) => (a.address ?? "").toLowerCase()).filter(Boolean),
			)
		: [];

	const content: MessageContent = {
		text: parsed.text ?? null,
		html: typeof parsed.html === "string" ? parsed.html : null,
		replyTo: parsed.replyTo?.value[0]?.address ?? null,
		bcc,
		headers,
		spamScore: Number.isFinite(score) ? score : null,
		attachments: attachmentsOf(parsed),
	};
	cache.set(guid, content);
	if (cache.size > MAX_CACHED) {
		const oldest = cache.keys().next().value;
		if (oldest !== undefined) cache.delete(oldest);
	}
	return content;
}

/** Content of many messages, at most 8 doveadm reads at a time. */
export async function getContents(
	email: string,
	guids: string[],
): Promise<Map<string, MessageContent>> {
	const out = new Map<string, MessageContent>();
	const queue = [...new Set(guids)];
	const worker = async (): Promise<void> => {
		for (let guid = queue.shift(); guid; guid = queue.shift()) {
			const content = await getContent(email, guid);
			if (content) out.set(guid, content);
		}
	};
	await Promise.all(Array.from({ length: Math.min(8, queue.length) }, worker));
	return out;
}

export async function getAttachment(
	email: string,
	guid: string,
	index: number,
): Promise<{ filename: string; contentType: string; content: Buffer } | null> {
	const source = await fetchSource(email, guid);
	if (source === null) return null;
	const parsed = await parseSource(source);
	const attachment = parsed.attachments[index];
	if (!attachment) return null;
	return {
		filename: attachment.filename ?? `attachment-${index + 1}`,
		contentType: attachment.contentType || "application/octet-stream",
		content: attachment.content,
	};
}
