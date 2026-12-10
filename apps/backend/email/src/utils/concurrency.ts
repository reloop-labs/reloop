/** Thrown by `withTimeout` so callers can tell a deadline from a real failure. */
export class TimeoutError extends Error {
	constructor(label: string, ms: number) {
		super(`${label} timed out after ${ms}ms`);
		this.name = "TimeoutError";
	}
}

/**
 * Reject after `ms` if `promise` has not settled. The underlying work is not
 * cancelled (pass an AbortSignal for that); this only bounds how long the
 * caller waits, so one hung send cannot hold a worker slot forever.
 */
export function withTimeout<T>(
	promise: Promise<T>,
	ms: number,
	label: string,
): Promise<T> {
	let timer: ReturnType<typeof setTimeout> | undefined;
	const deadline = new Promise<never>((_, reject) => {
		timer = setTimeout(() => reject(new TimeoutError(label, ms)), ms);
	});
	return Promise.race([promise, deadline]).finally(() => clearTimeout(timer));
}

export interface Limiter {
	/** Resolves once a slot is free. Every acquire must be paired with release. */
	acquire(): Promise<void>;
	release(): void;
	readonly active: number;
	readonly waiting: number;
}

/** Counting semaphore: at most `max` holders at once, FIFO for waiters. */
export function createLimiter(max: number): Limiter {
	if (!Number.isInteger(max) || max < 1) {
		throw new Error("Limiter max must be a positive integer");
	}
	let active = 0;
	const waiters: Array<() => void> = [];
	return {
		acquire() {
			if (active < max) {
				active++;
				return Promise.resolve();
			}
			// The slot is handed over directly in release(), so active stays put.
			return new Promise<void>((resolve) => waiters.push(resolve));
		},
		release() {
			const next = waiters.shift();
			if (next) next();
			else active = Math.max(0, active - 1);
		},
		get active() {
			return active;
		},
		get waiting() {
			return waiters.length;
		},
	};
}
