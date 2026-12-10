import { decryptSecret, encryptSecret } from "@reloop/db";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WebhookErrors } from "@reloop/webhook/error/webhook.error-response";
import { generateWebhookSecret } from "@reloop/webhook/utils/webhook-secret";
import { and, eq, isNull } from "drizzle-orm";
import { log } from "evlog";

export type WebhookSecretResponse = { id: string; secret: string };

const activeWebhook = (webhookId: string, organizationId: string) =>
	and(
		eq(schema.webhook.id, webhookId),
		eq(schema.webhook.organizationId, organizationId),
		isNull(schema.webhook.deletedAt),
	);

/** Plaintext signing secret. The route restricts this to privileged actors. */
export async function revealWebhookSecretController({
	webhookId,
	organizationId,
}: {
	webhookId: string;
	organizationId: string;
}): Promise<WebhookSecretResponse> {
	const [row] = await db
		.select({ id: schema.webhook.id, secret: schema.webhook.secret })
		.from(schema.webhook)
		.where(activeWebhook(webhookId, organizationId))
		.limit(1);
	if (!row) throw WebhookErrors.notFound(webhookId);
	return { id: row.id, secret: decryptSecret(row.secret) };
}

/**
 * Replace the signing secret with a server-generated one and return it once.
 * Also the way to move a legacy plaintext row onto encrypted storage.
 */
export async function rotateWebhookSecretController({
	webhookId,
	organizationId,
}: {
	webhookId: string;
	organizationId: string;
}): Promise<WebhookSecretResponse> {
	const secret = generateWebhookSecret();
	const [row] = await db
		.update(schema.webhook)
		.set({ secret: encryptSecret(secret), updatedAt: new Date() })
		.where(activeWebhook(webhookId, organizationId))
		.returning({ id: schema.webhook.id });
	if (!row) throw WebhookErrors.notFound(webhookId);
	log.info({ webhookId, organizationId, message: "Rotated webhook secret" });
	return { id: row.id, secret };
}
