import { campaignsConfig } from "@be/campaigns/campaigns.config";
import { parseRetryAfter } from "@be/campaigns/lib/campaign/batch";
import {
	INTERNAL_ORG_ID_HEADER,
	INTERNAL_SECRET_HEADER,
	INTERNAL_USER_ID_HEADER,
} from "@reloop/auth/middleware/types";
import { log } from "evlog";

/**
 * Mail trusts the internal secret and skips its API key scope check unless it
 * is told which key the send acts for. Contract with the mail service.
 */
export const INTERNAL_API_KEY_ID_HEADER = "x-reloop-api-key-id";
export const MAIL_SEND_TIMEOUT_MS = 60_000;

export function buildMailHeaders(params: {
	organizationId: string;
	userId: string;
	apiKeyId?: string | null;
	idempotencyKey?: string | null;
}): Record<string, string> {
	const headers: Record<string, string> = {
		"content-type": "application/json",
		"user-agent": "reloop-campaigns/1.0",
		[INTERNAL_SECRET_HEADER]: campaignsConfig.RELOOP_INTERNAL_SECRET,
		[INTERNAL_USER_ID_HEADER]: params.userId,
		[INTERNAL_ORG_ID_HEADER]: params.organizationId,
	};
	if (params.apiKeyId) headers[INTERNAL_API_KEY_ID_HEADER] = params.apiKeyId;
	if (params.idempotencyKey) headers["idempotency-key"] = params.idempotencyKey;
	return headers;
}

export async function sendCampaignMail(params: {
	organizationId: string;
	userId: string;
	from: string;
	to: string;
	subject: string;
	html: string;
	text: string;
	replyTo?: string | null;
	tags: { name: string; value: string }[];
	headers?: Record<string, string>;
	templateId?: string | null;
	/** API key that launched the send; forwarded so mail enforces its scope. */
	apiKeyId?: string | null;
	/** Deterministic per-recipient key so a retried send is never delivered twice. */
	idempotencyKey?: string | null;
}): Promise<{ emailLogId?: string; messageId?: string }> {
	const body: Record<string, unknown> = {
		from: params.from,
		to: params.to,
		subject: params.subject,
		html: params.html,
		text: params.text,
		tags: params.tags,
	};
	if (params.replyTo) body.reply_to = params.replyTo;
	if (params.headers && Object.keys(params.headers).length > 0) {
		body.headers = params.headers;
	}
	if (params.templateId?.trim()) {
		body.template = { id: params.templateId.trim(), variables: {} };
	}

	const url = `${campaignsConfig.BASE_URL.replace(/\/$/, "")}/api/mail/v1/send`;
	const res = await fetch(url, {
		method: "POST",
		headers: buildMailHeaders(params),
		body: JSON.stringify(body),
		// Bounded so an in-flight send always finishes well before a recipient
		// left in `sending` counts as stale (SENDING_STALE_MS in claim.ts).
		signal: AbortSignal.timeout(MAIL_SEND_TIMEOUT_MS),
	});

	const payload = (await res.json().catch(() => ({}))) as {
		id?: string;
		messageId?: string;
		message?: string;
		why?: string;
	};

	if (!res.ok) {
		const detail =
			payload.message || payload.why || `Mail API returned ${res.status}`;
		log.error({
			message: "Campaign mail send failed",
			status: res.status,
			detail,
			to: params.to,
		});
		const error = new Error(detail) as Error & {
			status?: number;
			retryAfterSeconds?: number;
		};
		error.status = res.status;
		const retryAfterSeconds = parseRetryAfter(res.headers.get("retry-after"));
		if (retryAfterSeconds != null) {
			error.retryAfterSeconds = retryAfterSeconds;
		}
		throw error;
	}

	return {
		emailLogId: payload.id,
		messageId: payload.messageId,
	};
}
