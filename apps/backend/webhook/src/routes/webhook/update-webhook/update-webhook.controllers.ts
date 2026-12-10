import { encryptSecret } from "@reloop/db";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WebhookErrors } from "@reloop/webhook/error/webhook.error-response";
import { MASKED_WEBHOOK_SECRET } from "@reloop/webhook/utils/webhook-secret";
import type { WebhookEventName } from "@reloop/webhook-events";
import { and, eq, isNull, ne } from "drizzle-orm";
import { log } from "evlog";
import type { WebhookTypes } from "../webhook.type";

export async function updateWebhookController({
	webhookId,
	organizationId,
	body,
}: {
	webhookId: string;
	organizationId: string;
	body: WebhookTypes.UpdateWebhookRequest;
}): Promise<WebhookTypes.WebhookResponse> {
	// Never log the body: it can carry the secret and custom auth headers.
	log.info({
		...{ webhookId, organizationId, fields: Object.keys(body) },
		message: "Updating webhook",
	});

	try {
		const existingWebhook = await db.query.webhook.findFirst({
			where: and(
				eq(schema.webhook.id, webhookId),
				eq(schema.webhook.organizationId, organizationId),
				isNull(schema.webhook.deletedAt),
			),
		});

		if (!existingWebhook) {
			throw WebhookErrors.notFound(webhookId);
		}

		const nameToUpdate = body.description ?? body.name;
		if (nameToUpdate && nameToUpdate !== existingWebhook.name) {
			const nameConflict = await db
				.select({ id: schema.webhook.id })
				.from(schema.webhook)
				.where(
					and(
						eq(schema.webhook.name, nameToUpdate),
						eq(schema.webhook.organizationId, organizationId),
						ne(schema.webhook.id, webhookId),
						isNull(schema.webhook.deletedAt),
					),
				)
				.limit(1);

			if (nameConflict[0]) {
				throw WebhookErrors.alreadyExists();
			}
		}

		const updateValues: Partial<typeof schema.webhook.$inferInsert> = {
			updatedAt: new Date(),
		};

		if (nameToUpdate !== undefined) updateValues.name = nameToUpdate;
		if (body.url !== undefined) updateValues.url = body.url;
		if (body.secret !== undefined)
			updateValues.secret = encryptSecret(body.secret);
		if (body.status !== undefined) updateValues.status = body.status;
		if (body.customHeaders !== undefined) {
			updateValues.customHeaders = body.customHeaders;
		}
		if (body.rateLimitEnabled !== undefined) {
			updateValues.rateLimitEnabled = body.rateLimitEnabled;
		}
		if (body.maxRequestsPerMinute !== undefined) {
			updateValues.maxRequestsPerMinute = body.maxRequestsPerMinute;
		}
		if (body.maxRetries !== undefined) {
			updateValues.maxRetries = body.maxRetries;
		}
		if (body.retryBackoffMultiplier !== undefined) {
			updateValues.retryBackoffMultiplier = body.retryBackoffMultiplier;
		}
		if (body.filteringOptions !== undefined) {
			updateValues.filteringOptions = body.filteringOptions;
		}

		const [updatedWebhook] = await db
			.update(schema.webhook)
			.set(updateValues)
			.where(
				and(
					eq(schema.webhook.id, webhookId),
					eq(schema.webhook.organizationId, organizationId),
					isNull(schema.webhook.deletedAt),
				),
			)
			.returning();

		if (!updatedWebhook) {
			throw WebhookErrors.updateFailed(webhookId);
		}

		// Replace event subscriptions when provided
		if (body.events !== undefined) {
			await db
				.delete(schema.webhookEventSubscription)
				.where(eq(schema.webhookEventSubscription.webhookId, webhookId));

			if (body.events.length > 0) {
				await db.insert(schema.webhookEventSubscription).values(
					body.events.map((eventId) => ({
						webhookId,
						eventId,
						isEnabled: true,
					})),
				);
			}
		}

		const updatedWebhookWithSubs = await db.query.webhook.findFirst({
			where: and(
				eq(schema.webhook.id, updatedWebhook.id),
				eq(schema.webhook.organizationId, organizationId),
			),
			with: {
				subscriptions: {
					where: eq(schema.webhookEventSubscription.isEnabled, true),
				},
				user: true,
			},
		});

		if (!updatedWebhookWithSubs) {
			throw WebhookErrors.updateFailed(webhookId);
		}

		return {
			id: updatedWebhookWithSubs.id,
			name: updatedWebhookWithSubs.name,
			url: updatedWebhookWithSubs.url,
			// The caller chose any new secret themselves; never echo the stored one.
			secret: MASKED_WEBHOOK_SECRET,
			status: updatedWebhookWithSubs.status,
			customHeaders: updatedWebhookWithSubs.customHeaders,
			rateLimitEnabled: updatedWebhookWithSubs.rateLimitEnabled,
			maxRequestsPerMinute: updatedWebhookWithSubs.maxRequestsPerMinute,
			maxRetries: updatedWebhookWithSubs.maxRetries,
			retryBackoffMultiplier: updatedWebhookWithSubs.retryBackoffMultiplier,
			filteringOptions: updatedWebhookWithSubs.filteringOptions,
			lastTriggeredAt:
				updatedWebhookWithSubs.lastTriggeredAt?.toISOString() || null,
			successCount: updatedWebhookWithSubs.successCount,
			failureCount: updatedWebhookWithSubs.failureCount,
			consecutiveFailures: updatedWebhookWithSubs.consecutiveFailures,
			events: updatedWebhookWithSubs.subscriptions.map(
				(s) => s.eventId as WebhookEventName,
			),
			createdBy: updatedWebhookWithSubs.user
				? {
						id: updatedWebhookWithSubs.user.id,
						name: updatedWebhookWithSubs.user.name,
						email: updatedWebhookWithSubs.user.email,
						image: updatedWebhookWithSubs.user.image,
					}
				: undefined,
			createdAt: updatedWebhookWithSubs.createdAt.toISOString(),
			updatedAt: updatedWebhookWithSubs.updatedAt.toISOString(),
		};
	} catch (error) {
		log.error({
			...{ webhookId, organizationId, error },
			message: "Error updating webhook",
		});
		throw error;
	}
}
