/** Chart-free series metadata, so cards can render legends without Recharts. */
export type EmailVolumePoint = {
	date: string;
	delivered: number;
	bounced: number;
	failed: number;
	other: number;
};

export const EMAIL_SERIES = [
	{ key: "delivered", label: "Delivered", color: "var(--chart-delivered)" },
	{ key: "bounced", label: "Bounced", color: "var(--chart-bounced)" },
	{ key: "failed", label: "Failed", color: "var(--chart-failed)" },
	{ key: "other", label: "Pending / other", color: "var(--chart-other)" },
] as const;

export function formatChartDate(date: string, withYear = false): string {
	return new Date(`${date}T00:00:00Z`).toLocaleDateString(undefined, {
		month: "short",
		day: "numeric",
		year: withYear ? "numeric" : undefined,
		timeZone: "UTC",
	});
}
