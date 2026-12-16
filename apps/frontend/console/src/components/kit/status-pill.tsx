import { cn } from "@reloop/ui/cn";
import type { ReactElement } from "react";

export type StatusTone =
	| "green"
	| "red"
	| "orange"
	| "blue"
	| "purple"
	| "gray";

/** Tone names kept for call-site compatibility; each maps to a status token. */
const TONE: Record<StatusTone, string> = {
	green: "bg-success-base/10 text-success-base ring-success-base/20",
	red: "bg-error-base/10 text-error-base ring-error-base/20",
	orange: "bg-warning-base/10 text-warning-base ring-warning-base/20",
	blue: "bg-information-base/10 text-information-base ring-information-base/20",
	purple: "bg-feature-base/10 text-feature-base ring-feature-base/20",
	gray: "bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200 dark:bg-white/[0.06] dark:ring-stroke-soft-100/40",
};

const GREEN = new Set([
	"active",
	"completed",
	"delivered",
	"sent",
	"open",
	"enabled",
	"published",
	"received",
	"processing",
]);
const RED = new Set([
	"suspended",
	"banned",
	"failed",
	"deleted",
	"disabled",
	"closed",
	"rejected",
]);
const ORANGE = new Set(["bounced", "spam", "past_due", "warning", "verifying"]);
const GRAY = new Set(["pending", "draft", "paused"]);
const PURPLE = new Set(["super-admin", "owner"]);

export function statusTone(status: string): StatusTone {
	const s = status.toLowerCase();
	if (GREEN.has(s)) return "green";
	if (RED.has(s)) return "red";
	if (ORANGE.has(s)) return "orange";
	if (GRAY.has(s)) return "gray";
	if (PURPLE.has(s)) return "purple";
	return "blue";
}

/** Small rounded status label; tone is inferred from the status unless given. */
export function StatusPill({
	status,
	tone,
	className,
}: {
	status: string;
	tone?: StatusTone;
	className?: string;
}): ReactElement {
	return (
		<span
			className={cn(
				"inline-flex items-center rounded-full px-2 py-0.5 font-medium text-[11px] capitalize ring-1 ring-inset",
				TONE[tone ?? statusTone(status)],
				className,
			)}
		>
			{status}
		</span>
	);
}
