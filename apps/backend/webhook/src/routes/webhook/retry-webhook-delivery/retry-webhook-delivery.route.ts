import { retryWebhookDeliveryXCodeSamples } from "@reloop/code-samples/webhook";
import { authMiddleware } from "@reloop/webhook/middleware/auth";
import { WebhookModel } from "@reloop/webhook/routes/webhook/webhook.model";
import { auditLogHook } from "@reloop/webhook/utils/audit-log";
import { requirePrivilegedWebhookActor } from "@reloop/webhook/utils/privileged-actor";
import { Elysia, t } from "elysia";
import { retryWebhookDeliveryController } from "./retry-webhook-delivery.controllers";

export const retryWebhookDeliveryRoute = new Elysia().use(authMiddleware).post(
	"/deliveries/:delivery_id/retry",
	async ({
		params: { delivery_id },
		authType,
		userId,
		organizationId,
		apiKeyId,
	}) => {
		// Re-sends a signed event with a fresh timestamp (a replay).
		await requirePrivilegedWebhookActor(
			{ authType, userId, organizationId, apiKeyId },
			"replay webhook deliveries",
		);
		return await retryWebhookDeliveryController({
			deliveryId: delivery_id,
			organizationId,
		});
	},
	{
		auth: true,
		params: t.Object({
			delivery_id: t.String({
				minLength: 1,
				description: "Webhook Delivery ID",
			}),
		}),
		response: {
			200: t.Object({
				success: t.Boolean(),
				message: t.String(),
				newDeliveryId: t.String(),
			}),
			400: WebhookModel.evlogError,
			401: WebhookModel.evlogError,
			403: WebhookModel.evlogError,
			404: WebhookModel.evlogError,
		},
		afterResponse: auditLogHook({
			resourceType: "webhook",
			action: "delivery_replayed",
		}),
		detail: {
			tags: ["Webhooks"],
			summary: "Retry webhook delivery",
			description:
				"Manually re-enqueues a specific webhook delivery attempt. Only organization owners and admins, or API keys without address restrictions, may call it.",
			"x-codeSamples": retryWebhookDeliveryXCodeSamples,
		},
	},
);
