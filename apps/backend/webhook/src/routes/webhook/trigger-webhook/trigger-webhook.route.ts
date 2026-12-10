import { triggerWebhookXCodeSamples } from "@reloop/code-samples/webhook";
import { authMiddleware } from "@reloop/webhook/middleware/auth";
import { WebhookModel } from "@reloop/webhook/routes/webhook/webhook.model";
import { auditLogHook } from "@reloop/webhook/utils/audit-log";
import { requirePrivilegedWebhookActor } from "@reloop/webhook/utils/privileged-actor";
import { Elysia } from "elysia";
import { triggerWebhookController } from "./trigger-webhook.controllers";

export const triggerWebhookRoute = new Elysia().use(authMiddleware).post(
	"/trigger",
	async ({ body, authType, userId, organizationId, apiKeyId }) => {
		// Fans a caller-chosen payload out to every subscribed endpoint, signed
		// as genuine, so it needs the same privilege as the signing secret.
		await requirePrivilegedWebhookActor(
			{ authType, userId, organizationId, apiKeyId },
			"trigger webhook events",
		);
		return await triggerWebhookController({
			event: body.event,
			payload: body.payload,
			organizationId,
			userId,
		});
	},
	{
		auth: true,
		body: WebhookModel.triggerWebhookBody,
		response: {
			200: WebhookModel.triggerWebhookResponse,
			401: WebhookModel.evlogError,
			403: WebhookModel.evlogError,
		},
		afterResponse: auditLogHook({
			resourceType: "webhook",
			action: "triggered",
		}),
		detail: {
			tags: ["Webhooks"],
			summary: "Trigger webhooks",
			description:
				"Triggers webhooks subscribed to a specific event. Only organization owners and admins, or API keys without address restrictions, may call it.",
			"x-codeSamples": triggerWebhookXCodeSamples,
		},
	},
);
