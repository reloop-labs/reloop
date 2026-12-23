/**
 * Node side of tests/bullmq_interop.rs: the real `bullmq` package from the
 * repo's node_modules (5.74.1), driven with campaigns' exact queue name, job
 * names, job ids and default job options (apps/backend/campaigns/src/queues/
 * campaign.queue.ts) and workflow's webhook-delivery options.
 *
 *   bun node.ts produce <redisUrl> <prefix> <campaignId>
 *   bun node.ts produce-webhook <redisUrl> <prefix> <deliveryId>
 *   bun node.ts produce-many <redisUrl> <prefix> <queue> <count> <idPrefix> [keepCompleted]
 *   bun node.ts consume <redisUrl> <prefix> <count>
 *   bun node.ts consume-webhook <redisUrl> <prefix> <count>
 *   bun node.ts work <redisUrl> <prefix> <queue> <seconds>
 *   bun node.ts stall <redisUrl> <prefix> <queue>
 *
 * Prints one JSON object per line on stdout.
 */
import { type Job, Queue, Worker } from "bullmq";

const [mode, url, prefix, ...rest] = process.argv.slice(2);
const arg = rest[0];
if (!mode || !url || !prefix || !arg)
	throw new Error("usage: node.ts <mode> <url> <prefix> <arg...>");
const connection = { url };
const print = (value: unknown): void => console.log(JSON.stringify(value));

// campaigns' Queue defaults.
const campaignDefaults = {
	attempts: 5,
	backoff: { type: "exponential", delay: 2000 },
	removeOnComplete: { count: 200 },
	removeOnFail: { count: 500 },
};

// workflow's webhookDeliveryJobOptions.
const webhookOptions = (id: string) => ({
	jobId: id,
	attempts: 7,
	backoff: { type: "webhook-retry" },
	removeOnComplete: { count: 500 },
	removeOnFail: { count: 1000 },
});

// workflow's worker `settings.backoffStrategy`, shortened for the test.
const backoffStrategy = (attemptsMade: number, type?: string): number => {
	print({ strategy: { attemptsMade, type } });
	return type === "webhook-retry" ? 100 : -1;
};

if (mode === "produce") {
	const cmp = arg;
	const queue = new Queue("campaign-send", {
		connection,
		prefix,
		defaultJobOptions: campaignDefaults,
	});
	// enqueueCampaignStart (delayed: a scheduled campaign).
	await queue.add(
		"start_campaign",
		{ type: "start_campaign", campaignId: cmp, organizationId: "org_interop" },
		{ jobId: `campaign-start-${cmp}`, delay: 300 },
	);
	// enqueueCampaignBatch.
	await queue.add(
		"send_batch",
		{
			type: "send_batch",
			campaignId: cmp,
			organizationId: "org_interop",
			batchIndex: 0,
			apiKeyId: "api_key_x",
		},
		{ jobId: `campaign-send-${cmp}-0`, delay: 0 },
	);
	await queue.add(
		"send_batch",
		{
			type: "send_batch",
			campaignId: cmp,
			organizationId: "org_interop",
			batchIndex: 1,
			failOnce: true,
		},
		{ jobId: `campaign-send-${cmp}-1`, delay: 0 },
	);
	const webhooks = new Queue("webhook-delivery", { connection, prefix });
	await webhooks.add(
		"deliver",
		{ deliveryId: `whd_${cmp}` },
		webhookOptions(`whd_${cmp}`),
	);
	print({ produced: 4 });
	await queue.close();
	await webhooks.close();
} else if (mode === "produce-webhook") {
	const webhooks = new Queue("webhook-delivery", { connection, prefix });
	await webhooks.add("deliver", { deliveryId: arg }, webhookOptions(arg));
	print({ produced: 1 });
	await webhooks.close();
} else if (mode === "produce-many") {
	const [name, count, idPrefix, keep] = rest;
	const queue = new Queue(name ?? "", { connection, prefix });
	for (let i = 0; i < Number(count); i++) {
		await queue.add(
			"job",
			{ i, by: "node", failOnce: i % 4 === 0 },
			{
				jobId: `${idPrefix}${i}`,
				attempts: 5,
				backoff: { type: "exponential", delay: 200 },
				...(keep ? { removeOnComplete: { count: Number(keep) } } : {}),
			},
		);
	}
	print({ produced: Number(count) });
	await queue.close();
} else if (mode === "consume") {
	const want = Number(arg);
	let done = 0;
	const failedOnce = new Set<string>();
	await new Promise<void>((resolve, reject) => {
		const timer = setTimeout(
			() => reject(new Error(`timeout after ${done} jobs`)),
			20_000,
		);
		const worker = new Worker(
			"campaign-send",
			async (job: Job) => {
				if (job.data.failOnce && !failedOnce.has(job.id ?? "")) {
					failedOnce.add(job.id ?? "");
					throw new Error("interop: fail once");
				}
				print({
					id: job.id,
					name: job.name,
					data: job.data,
					opts: job.opts,
					attemptsMade: job.attemptsMade,
					delay: job.delay,
					waited: (job.processedOn ?? 0) - job.timestamp,
				});
				return { ok: true };
			},
			{ connection, prefix, concurrency: 3 },
		);
		worker.on("completed", async () => {
			done += 1;
			if (done >= want) {
				clearTimeout(timer);
				await worker.close();
				resolve();
			}
		});
	});
} else if (mode === "consume-webhook") {
	const want = Number(arg);
	let done = 0;
	await new Promise<void>((resolve, reject) => {
		const timer = setTimeout(
			() => reject(new Error(`timeout after ${done} jobs`)),
			20_000,
		);
		const worker = new Worker(
			"webhook-delivery",
			async (job: Job) => {
				if (job.attemptsMade === 0) throw new Error("endpoint down");
				print({
					id: job.id,
					data: job.data,
					opts: job.opts,
					attemptsMade: job.attemptsMade,
				});
			},
			{ connection, prefix, settings: { backoffStrategy } },
		);
		worker.on("completed", async () => {
			done += 1;
			if (done >= want) {
				clearTimeout(timer);
				await worker.close();
				resolve();
			}
		});
	});
} else if (mode === "work") {
	// A generic worker on `arg` for `rest[1]` seconds, sharing the queue
	// with a Rust worker: fails each `failOnce` job's first attempt.
	const worker = new Worker(
		arg,
		async (job: Job) => {
			if (job.data.failOnce && job.attemptsMade === 0)
				throw new Error("interop: fail once");
			print({ id: job.id, attemptsMade: job.attemptsMade, by: "node" });
			return { by: "node" };
		},
		{
			connection,
			prefix,
			concurrency: 3,
			lockDuration: 1000,
			stalledInterval: 1000,
		},
	);
	await new Promise((resolve) => setTimeout(resolve, Number(rest[1]) * 1000));
	await worker.close();
} else if (mode === "stall") {
	// Takes one job and dies holding it (its lock then expires).
	await new Promise<void>(() => {
		new Worker(
			arg,
			async (job: Job) => {
				print({ id: job.id, stalling: true });
				setTimeout(() => process.exit(0), 100);
				await new Promise(() => {});
			},
			{ connection, prefix, lockDuration: 1000, stalledInterval: 1000 },
		);
	});
} else {
	throw new Error(`unknown mode ${mode}`);
}
process.exit(0);
