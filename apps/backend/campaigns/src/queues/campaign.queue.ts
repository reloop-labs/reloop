import { campaignsConfig } from "@be/campaigns/campaigns.config";
import { Queue } from "bullmq";

/**
 * `apiKeyId` is the API key that launched the campaign, when it was launched
 * with one. It rides along on every job so each mail send can name the key
 * and mail enforces that key's address scope. Absent for dashboard (session)
 * launches and for jobs queued before this field existed.
 */
export type CampaignJobData =
	| {
			type: "start_campaign";
			campaignId: string;
			organizationId: string;
			apiKeyId?: string;
	  }
	| {
			type: "send_batch";
			campaignId: string;
			organizationId: string;
			batchIndex: number;
			apiKeyId?: string;
			/** Legacy fan-out jobs may still carry a frozen recipient list. */
			recipientIds?: string[];
	  };

const connection = {
	url: campaignsConfig.REDIS_URL,
};

export const CAMPAIGN_QUEUE = "campaign-send";

export const campaignQueue = new Queue<CampaignJobData>(CAMPAIGN_QUEUE, {
	connection,
	defaultJobOptions: {
		attempts: 5,
		backoff: {
			type: "exponential",
			delay: 2000,
		},
		removeOnComplete: { count: 200 },
		removeOnFail: { count: 500 },
	},
});

export function campaignStartJobId(campaignId: string): string {
	return `campaign-start-${campaignId}`;
}

export function campaignBatchJobId(
	campaignId: string,
	batchIndex: number,
): string {
	return `campaign-send-${campaignId}-${batchIndex}`;
}

export async function enqueueCampaignStart(params: {
	campaignId: string;
	organizationId: string;
	delayMs?: number;
	apiKeyId?: string;
}): Promise<void> {
	const jobId = campaignStartJobId(params.campaignId);
	const existing = await campaignQueue.getJob(jobId);
	if (existing) {
		const state = await existing.getState();
		if (state === "active" || state === "waiting" || state === "delayed") {
			// A delayed start is replaced (new time, or a new launching key).
			if (state === "delayed") {
				await existing.remove().catch(() => undefined);
			} else {
				return;
			}
		} else {
			await existing.remove().catch(() => undefined);
		}
	}

	await campaignQueue.add(
		"start_campaign",
		{
			type: "start_campaign",
			campaignId: params.campaignId,
			organizationId: params.organizationId,
		},
		{
			jobId,
			delay: Math.max(0, params.delayMs ?? 0),
		},
	);
}

export async function enqueueCampaignBatch(params: {
	campaignId: string;
	organizationId: string;
	batchIndex: number;
	delayMs?: number;
	recipientIds?: string[];
	apiKeyId?: string;
}): Promise<void> {
	const jobId = campaignBatchJobId(params.campaignId, params.batchIndex);
	const existing = await campaignQueue.getJob(jobId);
	if (existing) {
		const state = await existing.getState();
		if (state === "active" || state === "waiting" || state === "delayed") {
			return;
		}
		await existing.remove().catch(() => undefined);
	}

	await campaignQueue.add(
		"send_batch",
		{
			type: "send_batch",
			campaignId: params.campaignId,
			organizationId: params.organizationId,
			batchIndex: params.batchIndex,
			...(params.recipientIds ? { recipientIds: params.recipientIds } : {}),
			...(params.apiKeyId ? { apiKeyId: params.apiKeyId } : {}),
		},
		{
			jobId,
			delay: Math.max(0, params.delayMs ?? 0),
		},
	);
}

export async function scheduleCampaignStart(params: {
	campaignId: string;
	organizationId: string;
	scheduledAt: Date;
	apiKeyId?: string;
}): Promise<void> {
	const delayMs = Math.max(0, params.scheduledAt.getTime() - Date.now());
	await enqueueCampaignStart({
		campaignId: params.campaignId,
		organizationId: params.organizationId,
		delayMs,
		apiKeyId: params.apiKeyId,
	});
}

export async function cancelCampaignStart(campaignId: string): Promise<void> {
	await removeJobIfIdle(campaignStartJobId(campaignId));
}

export async function campaignHasQueuedSend(
	campaignId: string,
): Promise<boolean> {
	const jobs = await campaignQueue.getJobs([
		"wait",
		"waiting",
		"delayed",
		"active",
		"paused",
		"waiting-children",
	]);
	return jobs.some(
		(job) =>
			job.data.campaignId === campaignId && job.data.type === "send_batch",
	);
}

export async function cancelCampaignJobs(campaignId: string): Promise<void> {
	await cancelCampaignStart(campaignId);
	const jobs = await campaignQueue.getJobs([
		"wait",
		"waiting",
		"delayed",
		"paused",
		"waiting-children",
	]);
	await Promise.all(
		jobs
			.filter((job) => job.data.campaignId === campaignId)
			.map((job) => job.remove().catch(() => undefined)),
	);
}

async function removeJobIfIdle(jobId: string): Promise<void> {
	const existing = await campaignQueue.getJob(jobId);
	if (!existing) return;
	const state = await existing.getState();
	if (state === "active") return;
	await existing.remove().catch(() => undefined);
}
