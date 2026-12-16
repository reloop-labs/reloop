import { cn } from "@reloop/ui/cn";
import type { ReactElement } from "react";

export type DeltaKind = "count" | "rate";
/** Which direction is good; `neutral` keeps the change grey. */
export type DeltaGood = "up" | "down" | "neutral";

type Direction = "up" | "down" | "flat";

function describe(
	current: number,
	previous: number,
	kind: DeltaKind,
): { direction: Direction; label: string } {
	if (kind === "rate") {
		const diff = (current - previous) * 100;
		const abs = Math.abs(diff);
		if (abs < 0.005) return { direction: "flat", label: "0 pts" };
		return {
			direction: diff > 0 ? "up" : "down",
			label: `${abs < 0.1 ? abs.toFixed(2) : abs.toFixed(1)} pts`,
		};
	}
	if (previous === 0) {
		return current > 0
			? { direction: "up", label: "new" }
			: { direction: "flat", label: "0%" };
	}
	const change = (current - previous) / previous;
	const abs = Math.abs(change);
	if (abs < 0.005) return { direction: "flat", label: "0%" };
	return {
		direction: change > 0 ? "up" : "down",
		label: `${(abs * 100).toFixed(abs < 0.1 ? 1 : 0)}%`,
	};
}

/**
 * Change vs the previous period. Counts compare relative growth; rates
 * compare percentage points. `good` decides green vs red.
 */
export function Delta({
	current,
	previous,
	kind,
	good,
	className,
}: {
	current: number;
	previous: number;
	kind: DeltaKind;
	good: DeltaGood;
	className?: string;
}): ReactElement {
	const { direction, label } = describe(current, previous, kind);
	const tone =
		direction === "flat" || good === "neutral"
			? "text-text-sub-600"
			: direction === good
				? "text-success-base"
				: "text-error-base";
	const verb =
		direction === "flat" ? "No change" : direction === "up" ? "Up" : "Down";

	return (
		<span
			className={cn(
				"inline-flex items-center gap-0.5 font-medium text-[12px] tabular-nums",
				tone,
				className,
			)}
			title={`${verb} ${label} vs previous period`}
		>
			<span aria-hidden>
				{direction === "up" ? "▲" : direction === "down" ? "▼" : "–"}
			</span>
			<span className="sr-only">{verb}</span>
			{label}
		</span>
	);
}
