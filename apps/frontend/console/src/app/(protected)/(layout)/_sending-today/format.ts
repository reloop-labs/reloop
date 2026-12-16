import { formatNumber } from "@fe/console/lib/format";

/** Ratio (0..1) as a short percentage: "97.4%", "0%", "<0.1%". */
export function formatPercent(ratio: number | null | undefined): string {
	if (ratio == null || !Number.isFinite(ratio) || ratio <= 0) return "0%";
	const pct = ratio * 100;
	if (pct < 0.1) return "<0.1%";
	if (pct >= 99.95 && ratio < 1) return ">99.9%";
	const rounded = pct >= 10 ? Math.round(pct * 10) / 10 : pct.toFixed(1);
	return `${Number(rounded)}%`;
}

/** Safe ratio; 0 when the denominator is 0. */
export function ratio(part: number, whole: number): number {
	return whole > 0 ? part / whole : 0;
}

export type RateTone = "ok" | "warn" | "bad";

/** Bounce-rate tone: amber above 3%, red above 5%. */
export function bounceTone(rate: number): RateTone {
	if (rate > 0.05) return "bad";
	if (rate > 0.03) return "warn";
	return "ok";
}

/** First recipient plus "+N" for the rest. */
export function recipientSummary(toEmails: unknown): string {
	if (Array.isArray(toEmails)) {
		const list = toEmails.filter((v): v is string => typeof v === "string");
		if (list.length === 0) return "-";
		const [first, ...rest] = list;
		return rest.length > 0 ? `${first} +${rest.length}` : (first ?? "-");
	}
	return typeof toEmails === "string" && toEmails ? toEmails : "-";
}

/** Full recipient list for a tooltip. */
export function recipientTitle(toEmails: unknown): string {
	if (Array.isArray(toEmails)) return toEmails.join(", ");
	return typeof toEmails === "string" ? toEmails : "";
}

/**
 * Time of an email in a compact list: "14:32" for today, "Mon 14:32"
 * within a week, otherwise "Dec 3, 14:32".
 */
export function formatListTime(iso: string, now: number = Date.now()): string {
	const date = new Date(iso);
	if (Number.isNaN(date.getTime())) return "-";
	const time = date.toLocaleTimeString(undefined, {
		hour: "2-digit",
		minute: "2-digit",
	});
	const today = new Date(now);
	if (date.toDateString() === today.toDateString()) return time;
	const ageMs = now - date.getTime();
	if (ageMs < 6 * 24 * 60 * 60 * 1000) {
		return `${date.toLocaleDateString(undefined, { weekday: "short" })} ${time}`;
	}
	return `${date.toLocaleDateString(undefined, { month: "short", day: "numeric" })}, ${time}`;
}

/** Plan id as a word for the plan badge. */
export function planLabel(plan: string): string {
	if (!plan) return "Free";
	return plan
		.split(/[-_]/)
		.map((part) => part.charAt(0).toUpperCase() + part.slice(1))
		.join(" ");
}

/** "1,240 sent · 1,201 delivered · 12 bounced · 3 failed". */
export function breakdownLine(row: {
	sent: number;
	delivered: number;
	pending: number;
	bounced: number;
	failed: number;
	complained: number;
}): string {
	const parts = [
		`${formatNumber(row.sent)} sent`,
		`${formatNumber(row.delivered)} delivered`,
	];
	if (row.pending > 0) parts.push(`${formatNumber(row.pending)} on the way`);
	parts.push(`${formatNumber(row.bounced)} bounced`);
	parts.push(`${formatNumber(row.failed)} failed`);
	if (row.complained > 0)
		parts.push(`${formatNumber(row.complained)} marked as spam`);
	return parts.join(" · ");
}
