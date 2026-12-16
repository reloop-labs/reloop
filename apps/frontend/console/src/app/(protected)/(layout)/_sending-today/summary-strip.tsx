import { formatNumber } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Skeleton } from "@reloop/ui/skeleton";
import type { ReactElement, ReactNode } from "react";
import { bounceTone, formatPercent, ratio } from "./format";
import type { SendingTotals } from "./types";

type Tone = "default" | "warning" | "error";

function SummaryTile({
	label,
	value,
	hint,
	tone = "default",
}: {
	label: string;
	value: ReactNode;
	hint?: ReactNode;
	tone?: Tone;
}): ReactElement {
	return (
		<div className="flex min-w-0 flex-col gap-1 rounded-2xl border border-stroke-soft-200 bg-bg-white-0 px-4 py-3.5 dark:border-stroke-soft-100/40 dark:bg-[#0c0c0c]">
			<span className="text-[13px] text-text-sub-600">{label}</span>
			<span
				className={cn(
					"font-semibold text-[26px] tabular-nums leading-tight tracking-tight",
					tone === "error" ? "text-error-base" : "text-text-strong-950",
				)}
			>
				{value}
			</span>
			<span className="min-h-[18px] text-[12px] text-text-soft-400">
				{hint}
			</span>
		</div>
	);
}

const GRID = "grid grid-cols-2 gap-2.5 sm:grid-cols-3 lg:grid-cols-5";

/** Five headline numbers for the selected period. */
export function SummaryStrip({
	totals,
	phrase,
}: {
	totals: SendingTotals;
	/** The period in words ("today", "in the last 7 days"). */
	phrase: string;
}): ReactElement {
	const bounceRate = ratio(totals.bounced, totals.sent);
	// Same thresholds as the table's Bounced column.
	const bounce = bounceTone(bounceRate);
	return (
		<section aria-label={`Totals ${phrase}`} className={GRID}>
			<SummaryTile
				label="Emails sent"
				value={formatNumber(totals.sent)}
				hint={
					totals.pending > 0
						? `${formatNumber(totals.pending)} still on the way`
						: undefined
				}
			/>
			<SummaryTile
				label="Delivered"
				value={formatNumber(totals.delivered)}
				hint={`${formatPercent(ratio(totals.delivered, totals.sent))} of sent`}
			/>
			<SummaryTile
				label="Bounced"
				value={formatNumber(totals.bounced)}
				tone={
					bounce === "bad" ? "error" : bounce === "warn" ? "warning" : "default"
				}
				hint={
					<span
						className={cn(
							bounce === "bad" && "text-error-base",
							bounce === "warn" && "text-warning-base",
						)}
					>
						{formatPercent(bounceRate)} of sent
						{bounce === "bad" ? " · too high" : ""}
						{bounce === "warn" ? " · getting high" : ""}
					</span>
				}
			/>
			<SummaryTile
				label="Failed"
				value={formatNumber(totals.failed)}
				tone={totals.failed > 0 ? "error" : "default"}
				hint={totals.failed > 0 ? "Not sent at all" : "None failed"}
			/>
			<SummaryTile
				label="Organizations sending"
				value={formatNumber(totals.organizations)}
			/>
		</section>
	);
}

export function SummaryStripSkeleton(): ReactElement {
	return (
		<div className={GRID}>
			{Array.from({ length: 5 }).map((_, i) => (
				<div
					key={i}
					className="flex flex-col gap-2 rounded-2xl border border-stroke-soft-200 px-4 py-3.5 dark:border-stroke-soft-100/40"
				>
					<Skeleton className="h-3.5 w-20" />
					<Skeleton className="h-7 w-24" />
					<Skeleton className="h-3 w-16" />
				</div>
			))}
		</div>
	);
}
