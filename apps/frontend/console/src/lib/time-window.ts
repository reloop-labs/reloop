/** Sending ranges on the landing page. */
export const SENDING_RANGES = ["today", "24h", "7d"] as const;
export type SendingRange = (typeof SENDING_RANGES)[number];

export const SENDING_RANGE_LABEL: Record<SendingRange, string> = {
	today: "Today",
	"24h": "Last 24h",
	"7d": "Last 7 days",
};

/** Words used in sentences, e.g. "No emails sent today". */
export const SENDING_RANGE_PHRASE: Record<SendingRange, string> = {
	today: "today",
	"24h": "in the last 24 hours",
	"7d": "in the last 7 days",
};

const MINUTE_MS = 60_000;
const HOUR_MS = 60 * MINUTE_MS;

/** Local midnight (the admin's browser time zone) of the day containing `now`. */
export function localMidnight(now: number): Date {
	const d = new Date(now);
	d.setHours(0, 0, 0, 0);
	return d;
}

/**
 * Start of the range as an ISO instant. Rolling ranges are floored to the
 * minute so the request (and the server's 30s cache key) stays stable
 * between refreshes.
 */
export function rangeSince(range: SendingRange, now: number): string {
	if (range === "today") return localMidnight(now).toISOString();
	const floored = Math.floor(now / MINUTE_MS) * MINUTE_MS;
	const hours = range === "24h" ? 24 : 24 * 7;
	return new Date(floored - hours * HOUR_MS).toISOString();
}

/** Short label for a `since` filter chip: "today", "yesterday" or a date. */
export function describeSince(iso: string, now: number = Date.now()): string {
	const date = new Date(iso);
	if (Number.isNaN(date.getTime())) return iso;
	const midnight = localMidnight(now);
	if (date.getTime() === midnight.getTime()) return "today";
	const yesterday = new Date(midnight);
	yesterday.setDate(yesterday.getDate() - 1);
	if (date.getTime() === yesterday.getTime()) return "yesterday";
	return date.toLocaleString(undefined, {
		month: "short",
		day: "numeric",
		hour: "2-digit",
		minute: "2-digit",
	});
}
