import { type BusEvent, bus, type EventPayloads } from "@reloop/bus";
import { createLimiter, withTimeout } from "@reloop/email/utils/concurrency";
import { log } from "evlog";

/**
 * Default slots per subscription. Each subject gets its own limiter, so a
 * burst of reputation notices cannot starve OTP delivery.
 */
export const DEFAULT_WORKER_CONCURRENCY = 8;

/**
 * Default deadline for one handler run (render + DB + send). The send itself
 * has its own, shorter timeout; this is the backstop that frees the slot if
 * something else (DB, render) hangs.
 */
export const DEFAULT_HANDLER_TIMEOUT_MS = 60_000;

export interface WorkerOptions {
	queue: string;
	concurrency?: number;
	timeoutMs?: number;
}

type Handler<T extends BusEvent> = (payload: EventPayloads[T]) => Promise<void>;

type SubscribeFn = <T extends BusEvent>(
	event: T,
	callback: (payload: EventPayloads[T]) => Promise<void>,
	options: { queue: string },
) => Promise<unknown>;

/**
 * Wrap a bus handler so messages run concurrently up to a bound.
 *
 * `bus.subscribe` awaits the callback before reading the next message, so a
 * handler awaited directly makes the whole subject serial: one hung send
 * blocked every OTP queued behind it. Here the callback only waits for a free
 * slot (backpressure when all are busy) and runs the handler in the
 * background under a deadline, so a stuck message holds one slot, not the queue.
 */
export function makeWorkerCallback<T extends BusEvent>(
	event: T,
	handler: Handler<T>,
	options: Omit<WorkerOptions, "queue">,
): (payload: EventPayloads[T]) => Promise<void> {
	const limiter = createLimiter(
		options.concurrency ?? DEFAULT_WORKER_CONCURRENCY,
	);
	const timeoutMs = options.timeoutMs ?? DEFAULT_HANDLER_TIMEOUT_MS;

	return async (payload) => {
		await limiter.acquire();
		void withTimeout(
			Promise.resolve().then(() => handler(payload)),
			timeoutMs,
			`${event} handler`,
		)
			.catch((error: unknown) => {
				log.error({
					event,
					error: error instanceof Error ? error.message : String(error),
					message: "Email worker handler failed",
				});
			})
			.finally(() => limiter.release());
	};
}

export async function subscribeWorker<T extends BusEvent>(
	event: T,
	handler: Handler<T>,
	options: WorkerOptions,
	subscribe: SubscribeFn = (e, cb, o) => bus.subscribe(e, cb, o),
): Promise<void> {
	await subscribe(event, makeWorkerCallback(event, handler, options), {
		queue: options.queue,
	});
}
