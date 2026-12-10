import axios from "axios";

/**
 * Signing-secret access and other "signed event" actions (reveal, rotate,
 * send test event, trigger, replay) are limited server-side to organization
 * owners and admins. The API returns the secret masked everywhere else.
 */

export type WebhookSecretResponse = { id: string; secret: string };

/** Shown when the server answers 403 or the role is known to be a member. */
export const WEBHOOK_ADMIN_ONLY_MESSAGE =
	"Only organization owners and admins can do this. Ask an owner or admin for access.";

/** Fetch the plaintext secret on demand. Never cache it. */
export async function revealWebhookSecret(webhookId: string): Promise<string> {
	const res = await axios.get<WebhookSecretResponse>(
		`/api/webhook/v1/${encodeURIComponent(webhookId)}/secret`,
		{ withCredentials: true },
	);
	return res.data.secret;
}

/** Replace the secret with a server-generated one; the response is the only copy. */
export async function rotateWebhookSecret(webhookId: string): Promise<string> {
	const res = await axios.post<WebhookSecretResponse>(
		`/api/webhook/v1/${encodeURIComponent(webhookId)}/rotate-secret`,
		{},
		{ withCredentials: true },
	);
	return res.data.secret;
}

/** User-facing message for a failed webhook action, with a clear 403 message. */
export function webhookActionErrorMessage(
	error: unknown,
	fallback: string,
): string {
	if (axios.isAxiosError(error)) {
		if (error.response?.status === 403) return WEBHOOK_ADMIN_ONLY_MESSAGE;
		const message: unknown = error.response?.data?.message;
		if (typeof message === "string" && message) return message;
	}
	return fallback;
}

/*
 * One-time hand-off of the secret returned by create to the detail page.
 * In memory only (never storage), consumed on first read, so a reload or a
 * second visit shows the masked value.
 */
const createdSecrets = new Map<string, string>();

export function stashCreatedWebhookSecret(
	webhookId: string,
	secret: string,
): void {
	createdSecrets.set(webhookId, secret);
}

export function takeCreatedWebhookSecret(
	webhookId: string,
): string | undefined {
	const secret = createdSecrets.get(webhookId);
	createdSecrets.delete(webhookId);
	return secret;
}
