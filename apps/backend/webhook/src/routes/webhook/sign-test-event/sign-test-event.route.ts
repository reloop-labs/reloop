import { authMiddleware } from "@reloop/webhook/middleware/auth";
import { WebhookModel } from "@reloop/webhook/routes/webhook/webhook.model";
import { requirePrivilegedWebhookActor } from "@reloop/webhook/utils/privileged-actor";
import { Elysia } from "elysia";
import { signTestEventController } from "./sign-test-event.controllers";

export const signTestEventRoute = new Elysia().use(authMiddleware).post(
	"/sign-test-event",
	async ({ body, authType, userId, organizationId, apiKeyId }) => {
		// Mints a valid signature for a caller-chosen body.
		await requirePrivilegedWebhookActor(
			{ authType, userId, organizationId, apiKeyId },
			"sign test events",
		);
		return await signTestEventController({
			webhookId: body.webhookId,
			event: body.event,
			payload: body.payload,
			organizationId,
		});
	},
	{
		auth: true,
		body: WebhookModel.signTestEventBody,
		response: {
			200: WebhookModel.signTestEventResponse,
			401: WebhookModel.evlogError,
			403: WebhookModel.evlogError,
		},
		// NOTE: Intentionally NO auditLogHook here! Test event triggers do not log event actions.
		detail: {
			tags: ["Webhooks"],
			summary: "Sign test webhook event",
			description:
				'Generates signed headers and body for sending a test webhook directly from the client without storing event actions or delivery records. The body carries `"test": true` and a `Reloop-Test: true` header. Only organization owners and admins, or API keys without address restrictions, may call it.',
		},
	},
);
