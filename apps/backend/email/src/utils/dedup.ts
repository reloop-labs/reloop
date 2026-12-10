import { createHash } from "node:crypto";
import { redis } from "@reloop/email/lib/redis";
import { log } from "evlog";

/** The subset of RedisCache the dedup helpers use (injectable for tests). */
export interface DedupStore {
	setIfAbsent(
		key: string,
		value: unknown,
		ttlSeconds: number,
	): Promise<boolean>;
	get<T>(key: string): Promise<T | undefined>;
	set(key: string, value: unknown, ttlSeconds?: number): Promise<void>;
	delete(key: string): Promise<void>;
}

/**
 * Atomically claim `key` (SET NX EX). Exactly one concurrent caller gets
 * true; the old get-then-set let two duplicates both pass the check.
 *
 * Fails open: if Redis is down we would rather send a duplicate than drop
 * an OTP or invite.
 */
export async function claimOnce(
	key: string,
	ttlSeconds: number,
	store: DedupStore = redis,
	value = "1",
): Promise<boolean> {
	try {
		return await store.setIfAbsent(key, value, ttlSeconds);
	} catch (error) {
		log.warn({
			key,
			error: error instanceof Error ? error.message : String(error),
			message: "Dedup claim failed; sending without dedup",
		});
		return true;
	}
}

/** Drop a claim after a failed send so a re-publish can go through. */
export async function releaseClaim(
	key: string,
	store: DedupStore = redis,
): Promise<void> {
	await store.delete(key).catch(() => {});
}

/**
 * Stored instead of the OTP itself so Redis never holds a live sign-in code.
 * Prefixed so RedisCache's JSON.parse on read never turns it into a number.
 */
export function otpFingerprint(otp: string): string {
	return `h:${createHash("sha256").update(otp).digest("hex")}`;
}

/**
 * OTP dedup keeps one key per (email, type), so a *new* code always goes out
 * but the same code published twice is sent once.
 *
 * SET NX decides the common case atomically. If a key already exists it holds
 * the previous code's fingerprint: equal means duplicate, different means the
 * user asked for a new code, which we record and send.
 */
export async function claimOtp(
	key: string,
	otp: string,
	ttlSeconds: number,
	store: DedupStore = redis,
): Promise<boolean> {
	const fingerprint = otpFingerprint(otp);
	if (await claimOnce(key, ttlSeconds, store, fingerprint)) return true;
	const existing = await store.get<string>(key);
	if (existing === fingerprint) return false;
	await store.set(key, fingerprint, ttlSeconds);
	return true;
}

/** Per-recipient cap on DNS-config mail, per hour. */
export const DNS_CONFIG_MAX_PER_RECIPIENT_HOUR = 5;
/** Same domain to the same recipient at most once per window. */
export const DNS_CONFIG_REPEAT_WINDOW_SECONDS = 10 * 60;

export interface ThrottleStore extends DedupStore {
	incrementWithTtl(key: string, ttlSeconds: number): Promise<number>;
}

/**
 * `dns_config.requested` carries a recipient the session user typed in, so
 * without a limit any account could make the platform send branded mail to
 * any address in a loop. The domain service should also limit this; this is
 * the backstop at the point of sending.
 */
export async function allowDnsConfigSend(
	email: string,
	domain: string,
	store: ThrottleStore = redis,
): Promise<boolean> {
	const recipient = email.trim().toLowerCase();
	const repeatKey = `email:dns-config:${recipient}:${domain.trim().toLowerCase()}`;
	if (!(await claimOnce(repeatKey, DNS_CONFIG_REPEAT_WINDOW_SECONDS, store))) {
		return false;
	}
	const count = await store.incrementWithTtl(
		`email:dns-config-rcpt:${recipient}`,
		60 * 60,
	);
	return count <= DNS_CONFIG_MAX_PER_RECIPIENT_HOUR;
}
