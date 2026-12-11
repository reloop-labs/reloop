import { type PinnedTransport, requestPinned } from "@reloop/webhook-delivery";
import { mailConfig } from "../mail.config";
import { MailErrors } from "./errors";
import { estimateAttachmentBytes } from "./size-gate";

const UPLOAD_KEY_RE = /(?:^|\/)(uploads\/\d{4}\/\d{2}\/[A-Za-z0-9._-]+)$/;
/** Fallback only — callers must pass the org's plan limit explicitly. */
export const DEFAULT_MAX_ATTACHMENT_BYTES = 10 * 1024 * 1024;
/** Whole-request deadline for one attachment fetch (headers and body). */
export const ATTACHMENT_FETCH_TIMEOUT_MS = 15_000;
/** Path attachments fetched at once per send, so one request can't fan out. */
export const ATTACHMENT_FETCH_CONCURRENCY = 4;

export type SendAttachment = {
	content?: string | Buffer | import("stream").Readable;
	filename?: string;
	path?: string;
	content_type?: string;
	content_id?: string;
};

export type MaterializedAttachment = {
	filename?: string;
	content: string | Buffer | import("stream").Readable;
	contentType?: string;
	cid?: string;
	path?: undefined;
};

export type RemoteAttachmentStore = {
	/** `maxBytes` lowers the store's own cap for this read. */
	get: (key: string, maxBytes?: number) => Promise<Buffer>;
};

export type UploadServiceStoreOptions = {
	cookie?: string | null;
	apiKey?: string | null;
	internalSecret?: string | null;
	userId?: string | null;
	organizationId?: string | null;
	/** Per-plan cap (organization_plan.max_attachment_bytes). */
	maxBytes?: number;
	/** Test override. Production uses `${BASE_URL}/api/upload`. */
	baseUrl?: string;
	fetchImpl?: typeof fetch;
};

export function s3KeyFromAttachmentPath(path: string): string | null {
	const trimmed = path.trim().split("?")[0] ?? "";
	const withoutAppPrefix = trimmed.replace(/^\/app\//, "");
	const match = withoutAppPrefix.match(UPLOAD_KEY_RE);
	return match?.[1] ?? null;
}

function isHttpUrl(value: string): boolean {
	return /^https?:\/\//i.test(value.trim());
}

/** Public HTTPS hosts only — never fetch local MinIO / Docker URLs. */
export function isPublicAttachmentUrl(value: string): boolean {
	if (!isHttpUrl(value)) return false;
	try {
		const host = new URL(value).hostname.toLowerCase();
		if (
			host === "localhost" ||
			host === "127.0.0.1" ||
			host === "0.0.0.0" ||
			host === "::1" ||
			host.endsWith(".local") ||
			host.endsWith(".internal") ||
			host === "minio" ||
			host === "reloop-minio" ||
			host.endsWith(".localhost")
		) {
			return false;
		}
		return true;
	} catch {
		return false;
	}
}

/** Reads a response body, aborting as soon as it passes `maxBytes`. */
async function readCapped(
	response: Response,
	maxBytes: number,
): Promise<Buffer> {
	const declared = Number(response.headers.get("content-length"));
	if (Number.isFinite(declared) && declared > maxBytes) {
		await response.body?.cancel().catch(() => {});
		throw new Error(`Attachment exceeds ${maxBytes} bytes (${declared})`);
	}
	if (!response.body) return Buffer.alloc(0);
	const chunks: Uint8Array[] = [];
	let total = 0;
	const reader = response.body.getReader();
	for (;;) {
		const { done, value } = await reader.read();
		if (done) break;
		total += value.byteLength;
		if (total > maxBytes) {
			await reader.cancel().catch(() => {});
			throw new Error(`Attachment exceeds ${maxBytes} bytes (${total})`);
		}
		chunks.push(value);
	}
	return Buffer.concat(chunks, total);
}

async function fetchBytes(
	url: string,
	fetchImpl: typeof fetch = fetch,
	headers?: HeadersInit,
	maxBytes: number = DEFAULT_MAX_ATTACHMENT_BYTES,
): Promise<Buffer> {
	const response = await fetchImpl(url, {
		// The upload service answers directly; never carry the internal
		// secret or the caller's credentials across a redirect.
		redirect: "error",
		signal: AbortSignal.timeout(ATTACHMENT_FETCH_TIMEOUT_MS),
		headers: {
			"user-agent": "ReloopMail/1.0",
			...headers,
		},
	});
	if (!response.ok) {
		await response.body?.cancel().catch(() => {});
		throw new Error(`HTTP ${response.status} fetching ${url}`);
	}
	return readCapped(response, maxBytes);
}

/** Rejects after `ms`, so a slow drip can't hold a send open indefinitely. */
function withDeadline<T>(promise: Promise<T>, ms: number): Promise<T> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = new Promise<never>((_, reject) => {
		timer = setTimeout(
			() => reject(new Error(`Attachment fetch timed out after ${ms}ms`)),
			ms,
		);
	});
	return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
}

export async function fetchPublicAttachment(
	url: string,
	transport: PinnedTransport = requestPinned,
	maxBytes: number = DEFAULT_MAX_ATTACHMENT_BYTES,
): Promise<Buffer> {
	if (!isPublicAttachmentUrl(url)) {
		throw new Error(`attachment URL is not a public http(s) address: ${url}`);
	}
	// requestPinned applies the SSRF guard (public addresses only, pinned
	// DNS, no redirects) and stops reading past maxBytes. Its timeout is per
	// socket inactivity, so the overall deadline is enforced here.
	const response = await withDeadline(
		transport({
			url,
			method: "GET",
			allowHttp: true,
			maxBytes,
			// Never mail a silently truncated file.
			onOverflow: "error",
			timeoutMs: ATTACHMENT_FETCH_TIMEOUT_MS,
			headers: { "user-agent": "ReloopMail/1.0" },
		}),
		ATTACHMENT_FETCH_TIMEOUT_MS,
	);
	if (response.status < 200 || response.status >= 300) {
		throw new Error(`HTTP ${response.status} fetching ${url}`);
	}
	return response.bodyBuffer;
}

export function createUploadServiceStore(
	opts: UploadServiceStoreOptions,
): RemoteAttachmentStore {
	const baseUrl = (
		opts.baseUrl ?? `${mailConfig.BASE_URL.replace(/\/+$/, "")}/api/upload`
	).replace(/\/+$/, "");
	const fetchImpl = opts.fetchImpl ?? fetch;
	const cookie = opts.cookie?.trim() || "";
	const apiKey = opts.apiKey?.trim() || "";
	const internalSecret = opts.internalSecret?.trim() || "";
	const userId = opts.userId?.trim() || "";
	const organizationId = opts.organizationId?.trim() || "";
	const hasInternalAuth = Boolean(internalSecret && userId && organizationId);
	const maxBytes = opts.maxBytes ?? DEFAULT_MAX_ATTACHMENT_BYTES;

	return {
		async get(key: string, readCap?: number) {
			if (!cookie && !apiKey && !hasInternalAuth) {
				throw new Error(
					"Upload service request is missing the session cookie (or API key)",
				);
			}
			const url = `${baseUrl}/v1/files/content?path=${encodeURIComponent(key)}`;
			return fetchBytes(
				url,
				fetchImpl,
				{
					...(cookie ? { cookie } : {}),
					...(apiKey ? { "x-api-key": apiKey } : {}),
					...(hasInternalAuth
						? {
								"x-internal-secret": internalSecret,
								"x-user-id": userId,
								"x-organization-id": organizationId,
							}
						: {}),
				},
				readCap === undefined ? maxBytes : Math.min(maxBytes, readCap),
			);
		},
	};
}

async function loadPathBytes(
	path: string,
	store: RemoteAttachmentStore,
	transport: PinnedTransport,
	maxBytes: number = DEFAULT_MAX_ATTACHMENT_BYTES,
): Promise<Buffer> {
	const key = s3KeyFromAttachmentPath(path);
	if (key) {
		try {
			return await store.get(key, maxBytes);
		} catch (error) {
			if (isPublicAttachmentUrl(path)) {
				return fetchPublicAttachment(path, transport, maxBytes);
			}
			throw error;
		}
	}

	if (isPublicAttachmentUrl(path)) {
		return fetchPublicAttachment(path, transport, maxBytes);
	}

	throw new Error("attachment path must be an upload key or a public URL");
}

/** Like Promise.all with at most `limit` tasks in flight; fails fast. */
async function mapLimit<T, R>(
	items: T[],
	limit: number,
	fn: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
	const results = new Array<R>(items.length);
	let next = 0;
	let failed = false;
	const worker = async (): Promise<void> => {
		while (!failed && next < items.length) {
			const index = next++;
			try {
				results[index] = await fn(items[index] as T, index);
			} catch (error) {
				failed = true;
				throw error;
			}
		}
	};
	await Promise.all(
		Array.from({ length: Math.min(limit, items.length) }, worker),
	);
	return results;
}

const OVER_LIMIT_RE = /exceeds \d+ bytes/;

/**
 * Turns request attachments into nodemailer attachments.
 *
 * `maxBytes` is the plan limit, which applies per file AND to all
 * attachments of the send combined (see size-gate.ts). Inline content is
 * sized up front by the size gate; path attachments are only known once
 * fetched, so the running total is enforced here and each fetch is capped
 * at what is left of the budget. Fetches run at most
 * {@link ATTACHMENT_FETCH_CONCURRENCY} at a time, each under a deadline.
 */
export async function materializeAttachments(
	attachments: SendAttachment[],
	store: RemoteAttachmentStore,
	transport: PinnedTransport = requestPinned,
	opts?: { maxBytes?: number; planId?: string },
): Promise<MaterializedAttachment[]> {
	const maxBytes = opts?.maxBytes ?? DEFAULT_MAX_ATTACHMENT_BYTES;
	const planId = opts?.planId ?? "unknown";
	const tooLarge = (filename: string, actualBytes: number) =>
		MailErrors.attachmentTooLarge({
			filename,
			actualBytes,
			limitBytes: maxBytes,
			planId,
		});

	const hasContent = (att: SendAttachment): boolean =>
		att.content !== undefined && att.content !== null && att.content !== "";

	// Inline content counts against the combined budget first.
	let totalBytes = 0;
	for (const att of attachments) {
		if (!hasContent(att)) continue;
		// Only strings and Buffers are mailed. nodemailer would read an
		// object's `path` from local disk or fetch its `href` unguarded.
		if (typeof att.content !== "string" && !Buffer.isBuffer(att.content)) {
			throw MailErrors.attachmentLoadFailed(
				att.filename ?? "(unnamed)",
				"attachment content must be a string (base64 or text)",
			);
		}
		totalBytes += estimateAttachmentBytes({ content: att.content }) ?? 0;
	}
	if (totalBytes > maxBytes) {
		throw tooLarge("all attachments combined", totalBytes);
	}

	return mapLimit(attachments, ATTACHMENT_FETCH_CONCURRENCY, async (att) => {
		if (hasContent(att)) {
			const content = att.content as string | Buffer;
			const size = Buffer.isBuffer(content)
				? content.byteLength
				: Buffer.byteLength(content, "utf8");
			if (size > maxBytes) {
				throw tooLarge(att.filename ?? "(unnamed)", size);
			}
			return {
				filename: att.filename,
				content,
				contentType: att.content_type,
				cid: att.content_id,
			};
		}

		if (!att.path) {
			throw MailErrors.attachmentLoadFailed(
				att.filename ?? "(unnamed)",
				"attachment is missing both content and path",
			);
		}

		// Never fetch more than what is left of the send's budget.
		const remaining = maxBytes - totalBytes;
		if (remaining <= 0) {
			throw tooLarge("all attachments combined", maxBytes + 1);
		}
		try {
			const content = await loadPathBytes(
				att.path,
				store,
				transport,
				remaining,
			);
			totalBytes += content.byteLength;
			if (content.byteLength > maxBytes) {
				throw tooLarge(att.filename ?? att.path, content.byteLength);
			}
			if (totalBytes > maxBytes) {
				throw tooLarge("all attachments combined", totalBytes);
			}
			return {
				filename: att.filename,
				content,
				contentType: att.content_type,
				cid: att.content_id,
			};
		} catch (error) {
			// Preserve plan-limit 413s; wrap only fetch failures.
			if (
				error instanceof Error &&
				(error as { status?: number }).status === 413
			) {
				throw error;
			}
			const reason = error instanceof Error ? error.message : String(error);
			if (OVER_LIMIT_RE.test(reason)) {
				throw tooLarge(
					remaining < maxBytes
						? "all attachments combined"
						: (att.filename ?? att.path),
					maxBytes + 1,
				);
			}
			throw MailErrors.attachmentLoadFailed(att.path, reason);
		}
	});
}
