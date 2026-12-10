import { log } from "evlog";

/**
 * Whether every bus subscriber is registered. Core NATS has no persistence:
 * until we are subscribed, OTPs and invites published by other services are
 * simply lost, so /health must report not-ready until then.
 */
let subscribed = false;

export function isReady(): boolean {
	return subscribed;
}

export function setReady(value: boolean): void {
	subscribed = value;
}

export interface RetryOptions {
	initialDelayMs?: number;
	maxDelayMs?: number;
	sleep?: (ms: number) => Promise<void>;
	/** Stop retrying (tests and shutdown). Checked before each attempt. */
	shouldStop?: () => boolean;
}

/** Exponential backoff with ±20% jitter, capped at `max`. */
export function backoffDelay(
	attempt: number,
	initial: number,
	max: number,
	random: () => number = Math.random,
): number {
	const base = Math.min(max, initial * 2 ** Math.max(0, attempt - 1));
	return Math.round(base * (0.8 + random() * 0.4));
}

const defaultSleep = (ms: number): Promise<void> =>
	new Promise((resolve) => setTimeout(resolve, ms));

/**
 * Run `start` until it succeeds, backing off between failures. Never gives
 * up: an email worker that is up but unsubscribed silently drops mail, which
 * is worse than one that keeps retrying and shouting in the logs.
 * Returns the number of attempts it took.
 */
export async function startWithRetry(
	start: () => Promise<void>,
	options: RetryOptions = {},
): Promise<number> {
	const initial = options.initialDelayMs ?? 1_000;
	const max = options.maxDelayMs ?? 30_000;
	const sleep = options.sleep ?? defaultSleep;

	for (let attempt = 1; ; attempt++) {
		if (options.shouldStop?.()) return attempt - 1;
		try {
			await start();
			setReady(true);
			if (attempt > 1) {
				log.info({ attempt, message: "Email bus subscribers recovered" });
			}
			return attempt;
		} catch (error) {
			setReady(false);
			const delay = backoffDelay(attempt, initial, max);
			log.error({
				attempt,
				retryInMs: delay,
				error: error instanceof Error ? error.message : String(error),
				message:
					"Email service is NOT subscribed to the bus; system mail (OTPs, invites) is being dropped. Retrying.",
			});
			await sleep(delay);
		}
	}
}
