/**
 * Node side of the Rust delivery worker's interop test: the TS workflow's
 * own queue name, job name, job options and backoff strategy
 * (`@reloop/webhook-delivery`), on a test key prefix.
 *
 *   bun bullmq-node.ts produce <redisUrl> <prefix> <deliveryId> <attempts>
 *   bun bullmq-node.ts consume <redisUrl> <prefix> <seconds>
 *
 * Prints one JSON object per line on stdout.
 */
import {
	getWebhookRetryDelayMs,
	WEBHOOK_DELIVERY_JOB,
	WEBHOOK_DELIVERY_QUEUE,
	WEBHOOK_RETRY_BACKOFF_TYPE,
	webhookDeliveryJobOptions,
} from "@reloop/webhook-delivery";
import { Queue, Worker } from "bullmq";

const [mode, url, prefix, ...rest] = process.argv.slice(2);
if (!mode || !url || !prefix) {
	throw new Error("usage: bullmq-node.ts <mode> <url> <prefix> <args...>");
}
const connection = { url };
const print = (value: unknown): void => {
	console.log(JSON.stringify(value));
};

if (mode === "produce") {
	const [deliveryId, attempts] = rest;
	if (!deliveryId) throw new Error("deliveryId required");
	const queue = new Queue(WEBHOOK_DELIVERY_QUEUE, { connection, prefix });
	await queue.add(
		WEBHOOK_DELIVERY_JOB,
		{ deliveryId },
		webhookDeliveryJobOptions(deliveryId, { attempts: Number(attempts ?? 7) }),
	);
	print({ produced: deliveryId });
	await queue.close();
} else if (mode === "consume") {
	const seconds = Number(rest[0] ?? 10);
	let done: () => void = () => {};
	const finished = new Promise<void>((resolve) => {
		done = resolve;
	});
	const worker = new Worker(
		WEBHOOK_DELIVERY_QUEUE,
		async (job) => {
			print({
				id: job.id,
				name: job.name,
				data: job.data,
				attemptsMade: job.attemptsMade,
				opts: job.opts,
			});
			done();
		},
		{
			connection,
			prefix,
			settings: {
				backoffStrategy: (attemptsMade, type) =>
					type === WEBHOOK_RETRY_BACKOFF_TYPE
						? getWebhookRetryDelayMs(attemptsMade)
						: 0,
			},
		},
	);
	await Promise.race([
		finished,
		new Promise((resolve) => setTimeout(resolve, seconds * 1000)),
	]);
	await worker.close();
} else {
	throw new Error(`unknown mode ${mode}`);
}
process.exit(0);
