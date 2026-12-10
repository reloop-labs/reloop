import {
	CAMPAIGN_BATCH_SIZE,
	nextBatchDelayMs,
} from "@be/campaigns/lib/campaign/batch";
import { reclaimStaleSending } from "@be/campaigns/lib/campaign/claim";
import { maybeCompleteCampaign } from "@be/campaigns/lib/campaign/complete";
import { sendCampaignRecipient } from "@be/campaigns/lib/campaign/send-recipient";
import { snapshotAudience } from "@be/campaigns/lib/campaign/snapshot";
import {
	campaignHasQueuedSend,
	enqueueCampaignBatch,
	enqueueCampaignStart,
} from "@be/campaigns/queues/campaign.queue";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, asc, eq, inArray, isNull, lte, or, sql } from "drizzle-orm";

export { CAMPAIGN_BATCH_SIZE } from "@be/campaigns/lib/campaign/batch";
export { maybeCompleteCampaign } from "@be/campaigns/lib/campaign/complete";
export { scheduleCampaignStart } from "@be/campaigns/queues/campaign.queue";

/**
 * How early a start job may fire relative to `scheduledAt` (clock skew
 * between Redis and Postgres). Guards against a stale start job left over
 * from an earlier schedule launching a campaign ahead of its new time.
 */
const SCHEDULE_EARLY_TOLERANCE_MS = 60_000;

export async function startCampaignSend(params: {
	campaignId: string;
	organizationId: string;
	apiKeyId?: string;
}): Promise<void> {
	// `draft` is deliberately not accepted: "send now" moves the campaign to
	// `sending` before queuing, so a draft here means it was unscheduled (or
	// never launched) and a leftover job must not send it.
	const dueBy = new Date(Date.now() + SCHEDULE_EARLY_TOLERANCE_MS);
	const [campaign] = await db
		.update(schema.campaign)
		.set({
			status: "sending",
			startedAt: sql`coalesce(${schema.campaign.startedAt}, now())`,
			updatedAt: new Date(),
		})
		.where(
			and(
				eq(schema.campaign.id, params.campaignId),
				eq(schema.campaign.organizationId, params.organizationId),
				isNull(schema.campaign.deletedAt),
				or(
					eq(schema.campaign.status, "sending"),
					and(
						eq(schema.campaign.status, "scheduled"),
						lte(schema.campaign.scheduledAt, dueBy),
					),
				),
			),
		)
		.returning();

	if (!campaign) return;

	try {
		await snapshotAudience(campaign);
	} catch (error) {
		// Guarded: if the campaign was cancelled meanwhile, leave it cancelled.
		await db
			.update(schema.campaign)
			.set({
				status: campaign.scheduledAt ? "scheduled" : "draft",
				lastError: error instanceof Error ? error.message : String(error),
				updatedAt: new Date(),
			})
			.where(
				and(
					eq(schema.campaign.id, campaign.id),
					eq(schema.campaign.status, "sending"),
				),
			);
		throw error;
	}

	if (await campaignHasQueuedSend(campaign.id)) return;

	await enqueueCampaignBatch({
		campaignId: campaign.id,
		organizationId: campaign.organizationId,
		batchIndex: 0,
		apiKeyId: params.apiKeyId,
	});
}

export async function sendCampaignBatch(params: {
	campaignId: string;
	organizationId: string;
	batchIndex: number;
	recipientIds?: string[];
	apiKeyId?: string;
}): Promise<void> {
	const campaign = await db.query.campaign.findFirst({
		where: eq(schema.campaign.id, params.campaignId),
	});
	if (!campaign || campaign.status !== "sending" || campaign.deletedAt) {
		return;
	}

	const isSequential = !params.recipientIds?.length;
	if (isSequential) {
		// A crashed worker can leave recipients stuck in `sending`. Only rows
		// stale long enough that no send can still be in flight are reclaimed
		// (see claim.ts); the resend reuses the Idempotency-Key regardless.
		await reclaimStaleSending(params.campaignId);
	}

	const recipientIds = isSequential
		? await loadNextRecipientIds(params.campaignId)
		: (params.recipientIds ?? []);

	if (recipientIds.length === 0) {
		await maybeCompleteCampaign(params.campaignId);
		return;
	}

	for (const recipientId of recipientIds) {
		const result = await sendCampaignRecipient(recipientId, {
			apiKeyId: params.apiKeyId,
		});
		if (result.outcome === "quota_exceeded") {
			await enqueueCampaignBatch({
				campaignId: params.campaignId,
				organizationId: params.organizationId,
				batchIndex: params.batchIndex + 1,
				delayMs: nextBatchDelayMs({ quotaExceeded: true }),
				apiKeyId: params.apiKeyId,
			});
			return;
		}
		if (result.outcome === "rate_limited") {
			await enqueueCampaignBatch({
				campaignId: params.campaignId,
				organizationId: params.organizationId,
				batchIndex: params.batchIndex + 1,
				delayMs: nextBatchDelayMs({
					rateLimited: true,
					retryAfterSeconds: result.retryAfterSeconds,
				}),
				apiKeyId: params.apiKeyId,
			});
			return;
		}
	}

	const morePending = await hasPendingRecipients(params.campaignId);
	if (morePending) {
		await enqueueCampaignBatch({
			campaignId: params.campaignId,
			organizationId: params.organizationId,
			batchIndex: params.batchIndex + 1,
			delayMs: nextBatchDelayMs({}),
			apiKeyId: params.apiKeyId,
		});
		return;
	}

	await maybeCompleteCampaign(params.campaignId);
}

/**
 * Re-queue a `sending` campaign whose batch loop stopped with recipients still
 * pending (e.g. it hit a quota before quota retries existed). Only `pending`
 * recipients are sent, so nobody receives the campaign twice. No-op when a
 * batch is already queued; completes the campaign when nothing is left.
 */
export async function resumeCampaignSend(params: {
	campaignId: string;
	organizationId: string;
	apiKeyId?: string;
}): Promise<void> {
	// No audience snapshot yet means the start job was lost before it ran
	// (e.g. Redis flushed). Re-run the start instead of "completing" a
	// campaign that never sent anything.
	if (!(await hasAnyRecipients(params.campaignId))) {
		await enqueueCampaignStart(params);
		return;
	}
	if (!(await hasPendingRecipients(params.campaignId))) {
		await maybeCompleteCampaign(params.campaignId);
		return;
	}
	if (await campaignHasQueuedSend(params.campaignId)) return;

	await enqueueCampaignBatch({
		campaignId: params.campaignId,
		organizationId: params.organizationId,
		batchIndex: 0,
		apiKeyId: params.apiKeyId,
	});
}

async function loadNextRecipientIds(campaignId: string): Promise<string[]> {
	const rows = await db
		.select({ id: schema.campaignRecipient.id })
		.from(schema.campaignRecipient)
		.where(
			and(
				eq(schema.campaignRecipient.campaignId, campaignId),
				eq(schema.campaignRecipient.status, "pending"),
			),
		)
		.orderBy(
			asc(schema.campaignRecipient.createdAt),
			asc(schema.campaignRecipient.id),
		)
		.limit(CAMPAIGN_BATCH_SIZE);

	return rows.map((row) => row.id);
}

async function hasAnyRecipients(campaignId: string): Promise<boolean> {
	const rows = await db
		.select({ id: schema.campaignRecipient.id })
		.from(schema.campaignRecipient)
		.where(eq(schema.campaignRecipient.campaignId, campaignId))
		.limit(1);
	return rows.length > 0;
}

async function hasPendingRecipients(campaignId: string): Promise<boolean> {
	const rows = await db
		.select({ id: schema.campaignRecipient.id })
		.from(schema.campaignRecipient)
		.where(
			and(
				eq(schema.campaignRecipient.campaignId, campaignId),
				inArray(schema.campaignRecipient.status, ["pending", "sending"]),
			),
		)
		.limit(1);
	return rows.length > 0;
}
