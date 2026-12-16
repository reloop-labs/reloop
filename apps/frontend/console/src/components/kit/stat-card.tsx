import { cn } from "@reloop/ui/cn";
import type { ReactElement, ReactNode } from "react";

/**
 * Two-layer card from the dashboard home (`HomeCardShell`): soft outer
 * frame with the header on it, inset white panel for the body.
 */
export function HomeCardShell({
	header,
	children,
	className,
	innerClassName,
}: {
	header?: ReactNode;
	children: ReactNode;
	className?: string;
	innerClassName?: string;
}): ReactElement {
	return (
		<div
			className={cn(
				"flex h-full flex-col overflow-hidden rounded-[18px] border border-stroke-soft-200 bg-bg-soft-50 dark:border-stroke-soft-100/40 dark:bg-white/[0.03]",
				className,
			)}
		>
			{header ? (
				<div className="shrink-0 px-5 pt-3 pb-2.5">{header}</div>
			) : null}
			<div
				className={cn(
					"m-0.5 flex min-h-0 flex-1 flex-col overflow-hidden rounded-2xl border border-stroke-soft-200 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-[#0c0c0c]",
					header ? "mt-0" : null,
					innerClassName,
				)}
			>
				{children}
			</div>
		</div>
	);
}

/** Title row for `HomeCardShell` `header`. */
export function HomeCardHeader({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<div className={cn("flex items-center justify-between gap-3", className)}>
			{children}
		</div>
	);
}

export type MetricTone = "default" | "success" | "warning" | "error";

/** Label / big number / hint (dashboard send-health `MetricStat`). */
export function MetricStat({
	label,
	value,
	hint,
	tone = "default",
	className,
}: {
	label: string;
	value: ReactNode;
	hint?: ReactNode;
	tone?: MetricTone;
	className?: string;
}): ReactElement {
	return (
		<div className={cn("flex min-w-0 flex-col gap-1", className)}>
			<span className="font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
				{label}
			</span>
			<span
				className={cn(
					"font-semibold text-title-h6 tabular-nums tracking-tight",
					tone === "success" && "text-success-base",
					tone === "warning" && "text-warning-base",
					tone === "error" && "text-error-base",
					tone === "default" && "text-text-strong-950",
				)}
			>
				{value}
			</span>
			{hint ? (
				<span className="text-paragraph-xs text-text-soft-400">{hint}</span>
			) : null}
		</div>
	);
}

/** Single metric in a `HomeCardShell`, for KPI rows. */
export function StatCard({
	title,
	action,
	className,
	...metric
}: {
	title: string;
	action?: ReactNode;
	className?: string;
	label: string;
	value: ReactNode;
	hint?: ReactNode;
	tone?: MetricTone;
}): ReactElement {
	return (
		<HomeCardShell
			className={className}
			header={
				<HomeCardHeader>
					<span className="font-medium text-[13px] text-text-strong-950">
						{title}
					</span>
					{action}
				</HomeCardHeader>
			}
		>
			<div className="p-4">
				<MetricStat {...metric} />
			</div>
		</HomeCardShell>
	);
}
