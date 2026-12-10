import { createId } from "@paralleldrive/cuid2";
import { decryptSecret } from "@reloop/db";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WebhookErrors } from "@reloop/webhook/error/webhook.error-response";
import {
	buildDeliveryHeaders,
	buildWebhookEnvelope,
	serializeWebhookEnvelope,
	signWebhookBody,
} from "@reloop/webhook-delivery";
import { and, eq, isNull } from "drizzle-orm";
import { log } from "evlog";
import type { WebhookTypes } from "../webhook.type";

/** Test events are told apart from real ones by id prefix, body flag and header. */
export const TEST_EVENT_ID_PREFIX = "whev_test_";
export const TEST_EVENT_HEADER = "Reloop-Test";

export async function signTestEventController({
	webhookId,
	event,
	payload,
	organizationId,
}: {
	webhookId: string;
	event: string;
	payload: Record<string, unknown>;
	organizationId: string;
}): Promise<WebhookTypes.SignTestEventResponse> {
	log.info({
		webhookId,
		event,
		organizationId,
		message: "Signing test webhook event",
	});

	const webhook = await db.query.webhook.findFirst({
		where: and(
			eq(schema.webhook.id, webhookId),
			eq(schema.webhook.organizationId, organizationId),
			isNull(schema.webhook.deletedAt),
		),
	});

	if (!webhook) {
		throw WebhookErrors.notFound(webhookId);
	}

	const eventId = `${TEST_EVENT_ID_PREFIX}${createId()}`;
	// The caller chooses the payload, so the signed body must say it is a
	// test: receivers can then reject it instead of trusting it as genuine.
	const envelope = {
		...buildWebhookEnvelope({
			id: eventId,
			type: event,
			createdAt: new Date().toISOString(),
			data: payload,
		}),
		test: true as const,
	};

	const rawBody = serializeWebhookEnvelope(envelope);
	const timestampSeconds = Math.floor(Date.now() / 1000);
	const secret = decryptSecret(webhook.secret);
	const signatureHex = signWebhookBody(secret, rawBody, timestampSeconds);
	const headers = {
		...buildDeliveryHeaders({
			eventId,
			timestampSeconds,
			signatureHex,
			customHeaders: webhook.customHeaders as Record<string, string> | null,
		}),
		// Set after custom headers so a customer header can't hide it.
		[TEST_EVENT_HEADER]: "true",
	};

	return {
		url: webhook.url,
		headers,
		body: envelope as unknown as Record<string, unknown>,
		rawBody,
	};
}
