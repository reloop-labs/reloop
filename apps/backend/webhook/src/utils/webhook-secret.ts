import { randomBytes } from "node:crypto";

/**
 * What get/list/update return in place of the signing secret. The plaintext
 * is only returned at creation, on rotation and on the privileged reveal
 * endpoint (GET /v1/:id/secret).
 */
export const MASKED_WEBHOOK_SECRET = "whsec_••••••••";

/** 32 random bytes, hex encoded, with the documented `whsec_` prefix. */
export function generateWebhookSecret(): string {
	return `whsec_${randomBytes(32).toString("hex")}`;
}
