import { emailConfig } from "@reloop/email/email.config";
import { sanitizeSubject } from "@reloop/email/utils/address";
import { withTimeout } from "@reloop/email/utils/concurrency";
import {
	describeEmailTransport,
	type EmailTransport,
	resolveEmailTransport,
} from "@reloop/email/utils/email-transport";
import { log } from "evlog";
import nodemailer from "nodemailer";
import type SMTPTransport from "nodemailer/lib/smtp-transport";

/**
 * Hard ceiling on one send. The reloop-email SDK used before had no timeout,
 * so one hung request held its subscription forever (OTPs included).
 */
export const SEND_TIMEOUT_MS = 20_000;

/** SMTP socket-level timeouts; the overall SEND_TIMEOUT_MS still applies. */
const SMTP_CONNECT_TIMEOUT_MS = 10_000;
const SMTP_SOCKET_TIMEOUT_MS = 15_000;

/** nodemailer options for a transport. Exported for tests. */
export function smtpTransportOptions(
	transport: Extract<EmailTransport, { kind: "smtp" | "mailpit" }>,
	insecureTls: boolean,
): SMTPTransport.Options {
	const timeouts = {
		connectionTimeout: SMTP_CONNECT_TIMEOUT_MS,
		greetingTimeout: SMTP_CONNECT_TIMEOUT_MS,
		socketTimeout: SMTP_SOCKET_TIMEOUT_MS,
	};
	if (transport.kind === "mailpit") {
		return { host: transport.host, port: transport.port, ...timeouts };
	}
	return {
		host: transport.host,
		port: transport.port,
		secure: transport.secure,
		// Without requireTLS nodemailer silently continues in plaintext when
		// STARTTLS is stripped, sending AUTH credentials in the clear.
		requireTLS: !transport.secure && Boolean(transport.user),
		auth: transport.user
			? { user: transport.user, pass: transport.pass }
			: undefined,
		tls: { rejectUnauthorized: !insecureTls },
		...timeouts,
	};
}

const transporters = new Map<string, nodemailer.Transporter>();

function smtpTransporter(
	transport: Extract<EmailTransport, { kind: "smtp" | "mailpit" }>,
): nodemailer.Transporter {
	const key = describeEmailTransport(transport);
	let existing = transporters.get(key);
	if (existing) return existing;

	existing = nodemailer.createTransport(
		smtpTransportOptions(transport, emailConfig.EMAIL_INSECURE_SKIP_TLS_VERIFY),
	);
	transporters.set(key, existing);
	return existing;
}

export interface SendEmailOptions {
	from: string;
	to: string | string[];
	subject: string;
	html?: string;
	text?: string;
	/**
	 * Optional API key override.
	 * Defaults to `RELOOP_API_KEY` (platform org that owns the sender domains).
	 */
	apiKey?: string;
}

/**
 * POST to the Reloop mail API, the same request the reloop-email SDK makes,
 * but with an abort deadline.
 */
async function sendViaReloopApi(
	apiKey: string,
	body: {
		from: string;
		to: string[];
		subject: string;
		html?: string;
		text?: string;
	},
	fetchImpl: typeof fetch = fetch,
): Promise<unknown> {
	const init: RequestInit & { tls?: { rejectUnauthorized: boolean } } = {
		method: "POST",
		headers: { "x-api-key": apiKey, "Content-Type": "application/json" },
		body: JSON.stringify(body),
		signal: AbortSignal.timeout(SEND_TIMEOUT_MS),
	};
	// Bun-specific, scoped to this request instead of process-wide.
	if (emailConfig.EMAIL_INSECURE_SKIP_TLS_VERIFY) {
		init.tls = { rejectUnauthorized: false };
	}
	const response = await fetchImpl(
		`${emailConfig.BASE_URL}/api/mail/v1/send`,
		init,
	);
	if (!response.ok) {
		const cause: unknown = await response.json().catch(() => ({}));
		throw new Error(
			`Reloop API Error: ${response.status} ${response.statusText}`,
			{ cause },
		);
	}
	if (response.status === 204) return {};
	return response.json();
}

/**
 * Send via the Reloop API when RELOOP_API_KEY is set, a configured SMTP relay
 * when SMTP_HOST is set, or Mailpit in development. Throws in production when
 * none is configured rather than writing to a Mailpit that is not running.
 *
 * Every send is bounded by SEND_TIMEOUT_MS. The subject is sanitized here as a
 * last line of defence, since several callers interpolate user-chosen names.
 */
export async function sendEmail(
	options: SendEmailOptions,
	fetchImpl: typeof fetch = fetch,
): Promise<unknown> {
	const subject = sanitizeSubject(options.subject);
	try {
		const transport = resolveEmailTransport(emailConfig, options.apiKey);

		// Recipients are PII: log them only at debug.
		log.debug?.({ to: options.to, message: "Sending system email" });

		if (transport.kind === "reloop") {
			log.info({ subject, message: "Sending email via Reloop API" });
			return await sendViaReloopApi(
				transport.apiKey,
				{
					from: options.from,
					to: Array.isArray(options.to) ? options.to : [options.to],
					subject,
					html: options.html,
					text: options.text,
				},
				fetchImpl,
			);
		}

		log.info({
			subject,
			transport: describeEmailTransport(transport),
			message: "Sending email via SMTP",
		});
		return await withTimeout(
			smtpTransporter(transport).sendMail({
				from: options.from,
				to: options.to,
				subject,
				html: options.html,
				text: options.text,
			}),
			SEND_TIMEOUT_MS,
			"SMTP send",
		);
	} catch (error) {
		const detail =
			error instanceof Error
				? {
						message: error.message,
						cause:
							error.cause instanceof Error
								? error.cause.message
								: error.cause
									? JSON.stringify(error.cause)
									: undefined,
					}
				: { message: String(error) };
		log.error({
			error: detail.message,
			cause: detail.cause,
			subject,
			message: "Failed to send email",
		});
		throw error;
	}
}
