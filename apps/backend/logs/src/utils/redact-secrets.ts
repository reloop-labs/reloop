/**
 * Audit logs are readable by organization members, so secrets must never be
 * stored in them. Reloop API keys (`rl_<env>_<secret>`) found anywhere in a
 * log's metadata, request details or body are replaced before insert,
 * whichever service sent them.
 */
const API_KEY_PATTERN = /\brl_[a-z]+_[A-Za-z0-9_-]{16,}/g;

export const REDACTED = "[redacted]";

export function redactSecrets<T>(value: T): T {
	if (typeof value === "string") {
		return value.replace(API_KEY_PATTERN, REDACTED) as T;
	}
	if (Array.isArray(value)) {
		return value.map((item) => redactSecrets(item)) as T;
	}
	if (value !== null && typeof value === "object") {
		if (value instanceof Date) return value;
		const out: Record<string, unknown> = {};
		for (const [key, item] of Object.entries(value)) {
			out[key] = redactSecrets(item);
		}
		return out as T;
	}
	return value;
}
