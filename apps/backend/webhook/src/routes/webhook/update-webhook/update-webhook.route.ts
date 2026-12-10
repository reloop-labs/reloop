import { updateWebhookXCodeSamples } from "@reloop/code-samples/webhook";
import { authMiddleware } from "@reloop/webhook/middleware/auth";
import { WebhookModel } from "@reloop/webhook/routes/webhook/webhook.model";
import type { WebhookTypes } from "@reloop/webhook/routes/webhook/webhook.type";
import { auditLogHook } from "@reloop/webhook/utils/audit-log";
import { requirePrivilegedWebhookActor } from "@reloop/webhook/utils/privileged-actor";
import { Elysia, t } from "elysia";
import { updateWebhookController } from "./update-webhook.controllers";

export const updateWebhookRoute = new Elysia().use(authMiddleware).patch(
	"/:webhook_id",
	async ({
		params: { webhook_id },
		body,
		authType,
		userId,
		organizationId,
		apiKeyId,
	}) => {
		// Whoever sets the secret knows it and can sign events as Reloop.
		if (body.secret !== undefined) {
			await requirePrivilegedWebhookActor(
				{ authType, userId, organizationId, apiKeyId },
				"change a webhook signing secret",
			);
		}
		return await updateWebhookController({
			webhookId: webhook_id,
			organizationId,
			body: body as WebhookTypes.UpdateWebhookRequest,
		});
	},
	{
		auth: true,
		params: t.Object({
			webhook_id: WebhookModel.webhookIdParam,
		}),
		body: WebhookModel.updateWebhookBody,
		response: {
			200: WebhookModel.webhookResponse,
			404: WebhookModel.evlogError,
			409: WebhookModel.evlogError,
			400: WebhookModel.evlogError,
			401: WebhookModel.evlogError,
			403: WebhookModel.evlogError,
		},
		afterResponse: auditLogHook({
			resourceType: "webhook",
			action: "updated",
		}),
		detail: {
			tags: ["Webhooks"],
			summary: "Update webhook",
			description:
				"Updates a webhook by its ID. The response returns the secret masked. Changing `secret` requires an organization owner or admin, or an API key without address restrictions.",
			"x-codeSamples": updateWebhookXCodeSamples,
		},
	},
);
