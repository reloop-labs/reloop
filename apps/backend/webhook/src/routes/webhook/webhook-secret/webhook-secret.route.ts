import { authMiddleware } from "@reloop/webhook/middleware/auth";
import { WebhookModel } from "@reloop/webhook/routes/webhook/webhook.model";
import { auditLogHook } from "@reloop/webhook/utils/audit-log";
import { requirePrivilegedWebhookActor } from "@reloop/webhook/utils/privileged-actor";
import { Elysia, t } from "elysia";
import {
	revealWebhookSecretController,
	rotateWebhookSecretController,
} from "./webhook-secret.controllers";

const params = t.Object({ webhook_id: WebhookModel.webhookIdParam });
const errors = {
	401: WebhookModel.evlogError,
	403: WebhookModel.evlogError,
	404: WebhookModel.evlogError,
};

export const webhookSecretRoute = new Elysia()
	.use(authMiddleware)
	.get(
		"/:webhook_id/secret",
		async ({
			params: { webhook_id },
			set,
			authType,
			userId,
			organizationId,
			apiKeyId,
		}) => {
			await requirePrivilegedWebhookActor(
				{ authType, userId, organizationId, apiKeyId },
				"reveal a webhook signing secret",
			);
			// Keep the plaintext out of browser and proxy caches.
			set.headers["cache-control"] = "no-store";
			return await revealWebhookSecretController({
				webhookId: webhook_id,
				organizationId,
			});
		},
		{
			auth: true,
			params,
			response: { 200: WebhookModel.webhookSecretResponse, ...errors },
			// The audit hook redacts `secret`; the entry records who revealed it.
			afterResponse: auditLogHook({
				resourceType: "webhook",
				action: "secret_revealed",
			}),
			detail: {
				tags: ["Webhooks"],
				summary: "Reveal webhook signing secret",
				description:
					"Returns the plaintext signing secret. Only organization owners and admins, or API keys without address restrictions, may call it. Get, list and update return the secret masked.",
			},
		},
	)
	.post(
		"/:webhook_id/rotate-secret",
		async ({
			params: { webhook_id },
			set,
			authType,
			userId,
			organizationId,
			apiKeyId,
		}) => {
			await requirePrivilegedWebhookActor(
				{ authType, userId, organizationId, apiKeyId },
				"rotate a webhook signing secret",
			);
			set.headers["cache-control"] = "no-store";
			return await rotateWebhookSecretController({
				webhookId: webhook_id,
				organizationId,
			});
		},
		{
			auth: true,
			params,
			response: { 200: WebhookModel.webhookSecretResponse, ...errors },
			afterResponse: auditLogHook({
				resourceType: "webhook",
				action: "secret_rotated",
			}),
			detail: {
				tags: ["Webhooks"],
				summary: "Rotate webhook signing secret",
				description:
					"Replaces the signing secret with a new server-generated one and returns it once. The old secret stops working immediately. Only organization owners and admins, or API keys without address restrictions, may call it.",
			},
		},
	);
