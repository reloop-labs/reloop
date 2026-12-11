import { randomUUID } from "node:crypto";
import { db } from "@reloop/db/client";
import { emailLog, mailbox } from "@reloop/db/schema";
import { createDoveadmClient } from "@reloop/mailstore/doveadm";
import { eq } from "drizzle-orm";
import { log } from "evlog";
import MailComposer from "nodemailer/lib/mail-composer";
import { mailConfig } from "../mail.config";
import { KumoOutcomeUnknownError, MailErrors } from "./errors";
import {
	createUploadServiceStore,
	materializeAttachments,
} from "./resolve-attachments";
import {
	assertInjectPayloadWithinLimit,
	getOrgAttachmentLimit,
} from "./size-gate";

export interface KumomtaHttpConfig {
	baseUrl: string;
	timeoutMs?: number;
}

export interface SendEmailOptions {
	from: string;
	fromName?: string;
	apiKey?: string;
	to: string | string[];
	subject: string;
	text?: string;
	html?: string;
	reply_to?: string | string[];
	cc?: string | string[];
	bcc?: string | string[];
	customHeaders?: Record<string, string>;
	scheduled_at?: string;
	channel_id?: string;
	cookie?: string | null;
	requestApiKey?: string | null;
	userId?: string | null;
	organizationId?: string | null;
	/** Per-plan cap. Resolved from organization_plan when omitted. */
	maxAttachmentBytes?: number;
	planId?: string;
	attachments?: Array<{
		content?: string | Buffer | import("stream").Readable;
		filename?: string;
		path?: string;
		content_type?: string;
		content_id?: string;
	}>;
	tags?: Array<{ name: string; value: string }>;
	/**
	 * File a copy in the sender's Sent folder when the sender is a Reloop
	 * mailbox. `html`/`text` are the untracked bodies the sender wrote.
	 */
	sentCopy?: { html?: string; text?: string };
	template?: {
		id?: string;
		slug?: string;
		variables?: Record<string, string | number>;
	};
}

// KumoMTA /api/inject/v1 response shape (per official API schema)
interface InjectResponse {
	success_count: number;
	fail_count: number;
	failed_recipients: string[]; // array of email addresses that failed
	errors: string[];
}

interface InjectRecipient {
	email: string;
}

interface InjectRequest {
	envelope_sender: string;
	recipients: InjectRecipient[];
	content: string;
}

/**
 * Fetch errors raised before KumoMTA could have read the request: nothing
 * was queued, so the send can be marked failed and retried. Anything else
 * (timeout, reset mid-request) may have been accepted.
 */
const NOT_SENT_FETCH_CODES = new Set([
	"ConnectionRefused",
	"FailedToOpenSocket",
	"ECONNREFUSED",
	"ENOTFOUND",
	"EAI_AGAIN",
]);

export function isDefinitelyNotSent(error: unknown): boolean {
	const code = (error as { code?: unknown } | null)?.code;
	return typeof code === "string" && NOT_SENT_FETCH_CODES.has(code);
}

/** KumoMTA inject recipients/envelope require bare addresses, not "Name <email>". */
function toBareEmail(value: string): string {
	let current = value.trim();
	for (let i = 0; i < 5; i++) {
		const angled = current.match(/<([^<>]+@[^<>]+)>/);
		if (angled?.[1]) {
			current = angled[1].trim();
			continue;
		}
		break;
	}
	const match = current.match(/[a-zA-Z0-9._%+-]+@[a-zA-Z0-9.-]+\.[a-zA-Z]{2,}/);
	return (match?.[0] ?? current).trim().toLowerCase();
}

export class KumomtaClient {
	private baseUrl: string;
	private timeoutMs: number;

	constructor(config: KumomtaHttpConfig) {
		this.baseUrl = config.baseUrl.replace(/\/+$/, "");
		this.timeoutMs = config.timeoutMs ?? 30_000;
	}

	async testConnection(): Promise<boolean> {
		try {
			const response = await fetch(`${this.baseUrl}/api/check-liveness/v1`, {
				method: "GET",
				signal: AbortSignal.timeout(5000),
			});
			const isAlive = response.ok;
			log.info({
				message: isAlive
					? "KumoMTA HTTP connection verified"
					: "KumoMTA HTTP connection check failed",
				baseUrl: this.baseUrl,
				status: response.status,
			});
			return isAlive;
		} catch (error) {
			log.error({
				message: "KumoMTA HTTP connection failed",
				error: error instanceof Error ? error.message : String(error),
				baseUrl: this.baseUrl,
			});
			return false;
		}
	}

	async sendEmail(
		options: SendEmailOptions,
	): Promise<{ id: string; messageId: string }> {
		const toList = Array.isArray(options.to) ? options.to : [options.to];
		// Resolve the plan limit first so oversized sends fail before MIME
		// composition, credit reservation side-effects, or KumoMTA traffic.
		let maxAttachmentBytes = options.maxAttachmentBytes;
		let planId = options.planId;
		if (maxAttachmentBytes == null && options.organizationId) {
			const limit = await getOrgAttachmentLimit(options.organizationId);
			maxAttachmentBytes = limit.maxAttachmentBytes;
			planId = limit.planId;
		}
		const { content, sentCopy, rfcMessageId } = await buildRfcMessage(options, {
			maxAttachmentBytes,
			planId,
		});

		// Deduplicate recipients across To, CC, and BCC to avoid multiple
		// deliveries to the same address. Envelope RCPT must be bare emails —
		// RFC 5322 "Name <email>" forms are only valid in message headers.
		const recipientSet = new Set<string>();

		for (const email of toList) {
			const bare = toBareEmail(email);
			if (bare) recipientSet.add(bare);
		}

		if (options.cc) {
			const ccList = Array.isArray(options.cc) ? options.cc : [options.cc];
			for (const email of ccList) {
				const bare = toBareEmail(email);
				if (bare) recipientSet.add(bare);
			}
		}

		if (options.bcc) {
			const bccList = Array.isArray(options.bcc) ? options.bcc : [options.bcc];
			for (const email of bccList) {
				const bare = toBareEmail(email);
				if (bare) recipientSet.add(bare);
			}
		}

		const envelopeSender = toBareEmail(options.from);

		const payload: InjectRequest = {
			envelope_sender: envelopeSender,
			recipients: Array.from(recipientSet).map((email) => ({ email })),
			content,
		};

		const authHeaders: Record<string, string> = {
			"Content-Type": "application/json",
		};
		if (options.apiKey) {
			authHeaders.Authorization = `Basic ${btoa(`:${options.apiKey}`)}`;
		}

		// Final guard on the base64-inflated wire payload so we return a
		// plan-aware 413 instead of leaking KumoMTA's generic 413 as a 500.
		const wireBody = JSON.stringify(payload);
		assertInjectPayloadWithinLimit(Buffer.byteLength(wireBody, "utf8"));

		let response: Response;
		try {
			response = await fetch(`${this.baseUrl}/api/inject/v1`, {
				method: "POST",
				headers: authHeaders,
				body: wireBody,
				signal: AbortSignal.timeout(this.timeoutMs),
			});
		} catch (error) {
			log.error({
				message: "Failed to reach KumoMTA HTTP API",
				error: error instanceof Error ? error.message : String(error),
				from: options.from,
				to: options.to,
			});
			if (isDefinitelyNotSent(error)) throw error;
			// Timed out or dropped after the request went out: KumoMTA may
			// have queued it, so it must not be treated as a failed send.
			throw new KumoOutcomeUnknownError(
				error instanceof Error ? error.message : String(error),
			);
		}

		if (response.status === 422) {
			const errorBody = await response
				.text()
				.catch(() => "422 Unprocessable Entity");
			log.error({
				message: "KumoMTA rejected message: content syntax error (422)",
				body: errorBody,
				from: options.from,
				to: options.to,
			});
			throw MailErrors.kumoMtaError(
				422,
				`Invalid message content: ${errorBody}`,
			);
		}

		if (!response.ok) {
			const errorBody = await response
				.text()
				.catch(() => `HTTP ${response.status}`);
			log.error({
				message: "KumoMTA HTTP API returned non-2xx",
				status: response.status,
				body: errorBody,
				from: options.from,
				to: options.to,
			});
			throw MailErrors.kumoMtaError(response.status, errorBody);
		}

		let result: InjectResponse;
		try {
			result = (await response.json()) as InjectResponse;
		} catch (error) {
			// 2xx means KumoMTA accepted the request; only the body was lost.
			throw new KumoOutcomeUnknownError(
				`unreadable inject response: ${error instanceof Error ? error.message : String(error)}`,
			);
		}

		// Surface partial failures — KumoMTA returns 200 even when some
		// recipients were rejected.
		if ((result.fail_count ?? 0) > 0 || (result.errors?.length ?? 0) > 0) {
			const reason =
				[
					...(result.failed_recipients ?? []).map(
						(email) => `failed: ${email}`,
					),
					...(result.errors ?? []),
				].join("; ") || "unknown injection failure";
			log.error({
				message: "KumoMTA injection had failures",
				fail_count: result.fail_count,
				failed_recipients: result.failed_recipients,
				errors: result.errors,
				from: options.from,
				to: options.to,
			});
			// Some recipients were queued: the message is out, so a "failed"
			// row (which frees the idempotency key) would invite a duplicate
			// send to the recipients that did get it.
			if ((result.success_count ?? 0) > 0) {
				throw new KumoOutcomeUnknownError(`partial acceptance: ${reason}`);
			}
			throw MailErrors.kumoMtaError(200, reason);
		}

		// KumoMTA inject/v1 does not return a per-message ID in its response.
		// We use the X-Email-Log-ID custom header value we injected as the stable
		// message identifier that ties the inject call back to our emailLog row.
		const messageId = options.customHeaders?.["X-Email-Log-ID"] ?? "";

		log.info({
			message: "Email injected via KumoMTA HTTP API",
			messageId,
			from: options.from,
			to: options.to,
			subject: options.subject,
			success_count: result.success_count,
		});

		if (messageId) await recordRfcMessageId(messageId, rfcMessageId);
		if (sentCopy) {
			await fileInSentFolder(toBareEmail(options.from), sentCopy, messageId);
		}

		return { id: messageId, messageId };
	}

	getConfig(): KumomtaHttpConfig {
		return { baseUrl: this.baseUrl };
	}
}

/**
 * Build an RFC 5322 formatted message string with headers and body.
 * Tracking injection is handled upstream in step-5b — this function
 * only handles MIME composition.
 */
/** Internal routing headers: read by the outbound MTA, never kept in Sent. */
const INTERNAL_HEADER_RE =
	/^x-(api-key|org-id|domain-id|email-log-id|reloop-)/i;

export async function buildRfcMessage(
	options: SendEmailOptions,
	limits?: { maxAttachmentBytes?: number; planId?: string },
): Promise<{ content: string; sentCopy: string | null; rfcMessageId: string }> {
	const attachments = options.attachments?.length
		? await materializeAttachments(
				options.attachments,
				createUploadServiceStore({
					cookie: options.cookie,
					apiKey: options.requestApiKey,
					internalSecret: mailConfig.RELOOP_INTERNAL_SECRET,
					userId: options.userId,
					organizationId: options.organizationId,
					maxBytes: limits?.maxAttachmentBytes,
				}),
				undefined,
				{ maxBytes: limits?.maxAttachmentBytes, planId: limits?.planId },
			)
		: undefined;

	// One Message-ID for the sent message and its Sent-folder copy, so
	// replies thread against both.
	const senderDomain = toBareEmail(options.from).split("@")[1] || "reloop.sh";
	const rfcMessageId = `<${randomUUID()}@${senderDomain}>`;

	const mailOptions: import("nodemailer/lib/mailer").Options = {
		from: options.fromName
			? `${options.fromName} <${options.from}>`
			: options.from,
		to: options.to,
		subject: options.subject,
		text: options.text,
		html: options.html,
		replyTo: options.reply_to,
		cc: options.cc,
		bcc: options.bcc,
		headers: options.customHeaders,
		attachments,
		messageId: rfcMessageId,
		// Content is always inline. Never let nodemailer read local files or
		// fetch URLs named in the message (that would bypass the SSRF guard).
		disableFileAccess: true,
		disableUrlAccess: true,
	};

	const content = (
		await new MailComposer(mailOptions).compile().build()
	).toString();

	let sentCopy: string | null = null;
	const streamed = attachments?.some(
		(a) =>
			a.content !== undefined &&
			typeof a.content === "object" &&
			!Buffer.isBuffer(a.content),
	);
	if (options.sentCopy && !streamed) {
		const node = new MailComposer({
			...mailOptions,
			html: options.sentCopy.html ?? mailOptions.html,
			text: options.sentCopy.text ?? mailOptions.text,
			headers: Object.fromEntries(
				Object.entries(options.customHeaders ?? {}).filter(
					([name]) => !INTERNAL_HEADER_RE.test(name),
				),
			),
		}).compile();
		// The sender's copy keeps Bcc, like every mail client's Sent folder.
		// (MimeNode supports keepBcc; @types/nodemailer omits it.)
		Object.assign(node, { keepBcc: true });
		sentCopy = (await node.build()).toString();
	}

	return { content, sentCopy, rfcMessageId };
}

/** Lets delivery status be matched to the message in the mailbox later. */
async function recordRfcMessageId(
	emailLogId: string,
	rfcMessageId: string,
): Promise<void> {
	try {
		await db
			.update(emailLog)
			.set({ rfcMessageId })
			.where(eq(emailLog.id, emailLogId));
	} catch (err) {
		log.warn({
			message: "Failed to record RFC Message-ID",
			emailLogId,
			error: err instanceof Error ? err.message : String(err),
		});
	}
}

/**
 * Saves the sender's copy in their mailbox's Sent folder (Dovecot). Best
 * effort: the message is already on its way, so a failure is logged only.
 */
async function fileInSentFolder(
	senderEmail: string,
	source: string,
	emailLogId: string,
): Promise<void> {
	// No mail store configured (yet): nothing to file into.
	if (!mailConfig.DOVEADM_API_KEY) return;
	try {
		const box = await db.query.mailbox.findFirst({
			where: eq(mailbox.email, senderEmail.toLowerCase()),
			columns: { email: true },
		});
		if (!box) return;
		await mailstore.save(box.email, "Sent", source, ["\\Seen"]);
	} catch (err) {
		log.warn({
			message: "Failed to file sent message in the Sent folder",
			emailLogId,
			error: err instanceof Error ? err.message : String(err),
		});
	}
}

const mailstore = createDoveadmClient({
	url: mailConfig.DOVEADM_URL,
	apiKey: mailConfig.DOVEADM_API_KEY,
	imap: {
		servername: mailConfig.MAILSTORE_IMAP_SERVERNAME,
		// Local Dovecot has a self-signed certificate.
		insecureTls: mailConfig.NODE_ENV !== "production",
	},
});

export const kumomtaClient = new KumomtaClient({
	baseUrl: mailConfig.KUMOMTA_HTTP_URL,
});
