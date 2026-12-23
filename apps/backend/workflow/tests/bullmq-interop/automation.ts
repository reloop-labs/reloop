/**
 * Node side of the automation-queue interop test (src/engine/tests.rs): the
 * real `bullmq` package from the repo's node_modules, driven exactly as
 * apps/backend/workflow/src/queues/automation.queue.ts does (queue name,
 * defaultJobOptions, job name, job id, data).
 *
 *   bun automation.ts produce <redisUrl> <prefix> <enrollmentId> <stepRunId> <organizationId>
 *   bun automation.ts consume <redisUrl> <prefix> <count>
 *
 * Prints one JSON object per line on stdout.
 */
import { type Job, Queue, Worker } from "bullmq";

const [mode, url, prefix, ...rest] = process.argv.slice(2);
if (!mode || !url || !prefix)
	throw new Error("usage: automation.ts <mode> <url> <prefix> ...");
const connection = { url };
const AUTOMATION_QUEUE = "automation-queue";

if (mode === "produce") {
	const [enrollmentId, stepRunId, organizationId] = rest;
	const queue = new Queue(AUTOMATION_QUEUE, {
		connection,
		prefix,
		defaultJobOptions: {
			attempts: 5,
			backoff: { type: "exponential", delay: 2000 },
			removeOnComplete: { count: 200 },
			removeOnFail: { count: 500 },
		},
	});
	await queue.add(
		"run_step",
		{ type: "run_step", enrollmentId, stepRunId, organizationId },
		{ jobId: `auto-step-${stepRunId}`, delay: 0 },
	);
	console.log(JSON.stringify({ produced: 1 }));
	await queue.close();
} else if (mode === "consume") {
	const want = Number(rest[0]);
	let done = 0;
	await new Promise<void>((resolve, reject) => {
		const timer = setTimeout(
			() => reject(new Error(`timeout after ${done} jobs`)),
			20_000,
		);
		const worker = new Worker(
			AUTOMATION_QUEUE,
			async (job: Job) => {
				console.log(
					JSON.stringify({
						id: job.id,
						name: job.name,
						data: job.data,
						opts: job.opts,
						attemptsMade: job.attemptsMade,
						delay: job.delay,
						finalAttempt: job.attemptsMade + 1 >= (job.opts.attempts ?? 1),
					}),
				);
				return { ok: true };
			},
			{ connection, prefix, concurrency: 10 },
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
} else {
	throw new Error(`unknown mode ${mode}`);
}
process.exit(0);
