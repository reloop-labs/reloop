export const RANGES = ["7d", "30d", "90d"] as const;

export type AnalyticsRange = (typeof RANGES)[number];

export const RANGE_LABEL: Record<AnalyticsRange, string> = {
	"7d": "7 days",
	"30d": "30 days",
	"90d": "90 days",
};

/** `part / whole`, 0 when `whole` is 0. */
export function ratio(part: number, whole: number): number {
	return whole > 0 ? part / whole : 0;
}

/**
 * A 0..1 ratio as a percentage. Small rates (complaints) keep two decimals
 * so 0.08% does not read as 0%.
 */
export function formatRate(value: number): string {
	const pct = value * 100;
	if (pct === 0) return "0%";
	if (pct < 1) return `${pct.toFixed(2)}%`;
	if (pct < 10) return `${pct.toFixed(1)}%`;
	return `${pct.toFixed(0)}%`;
}

/** Compact count for tight tiles: 12.4K, 3.1M. */
export function formatCompact(n: number): string {
	return Intl.NumberFormat(undefined, {
		notation: "compact",
		maximumFractionDigits: 1,
	}).format(n);
}
