import { SectionCard } from "@fe/console/components/kit/section-card";
import type { MetricTone } from "@fe/console/components/kit/stat-card";
import { cn } from "@reloop/ui/cn";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import type { ReactElement, ReactNode } from "react";

/**
 * Tile grid with hairline dividers. Tiles draw their right/bottom border and
 * the grid is pulled 1px out so the outer edge borders are clipped.
 */
export function MetricTileGrid({
	children,
	className,
}: {
	children: ReactNode;
	/** Column classes, e.g. `grid-cols-2 lg:grid-cols-3`. */
	className?: string;
}): ReactElement {
	return (
		<div className="overflow-hidden">
			<div className={cn("-mr-px -mb-px grid", className)}>{children}</div>
		</div>
	);
}

const TILE =
	"flex min-w-0 flex-col gap-1 border-stroke-soft-100 border-r border-b p-4 dark:border-stroke-soft-100/40";

/** One metric: label, big value, change vs previous period, hint. */
export function MetricTile({
	label,
	value,
	delta,
	hint,
	tone = "default",
	href,
	children,
	className,
}: {
	label: string;
	value: ReactNode;
	delta?: ReactNode;
	hint?: ReactNode;
	tone?: MetricTone;
	href?: string;
	/** Extra content under the numbers, e.g. a sparkline. */
	children?: ReactNode;
	className?: string;
}): ReactElement {
	const body = (
		<>
			<span className="flex items-center gap-1.5 truncate font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
				{tone === "error" || tone === "warning" ? (
					<span
						aria-hidden
						className={cn(
							"h-1.5 w-1.5 shrink-0 rounded-full",
							tone === "error" ? "bg-error-base" : "bg-warning-base",
						)}
					/>
				) : null}
				{label}
			</span>
			<span
				className={cn(
					"truncate font-semibold text-title-h6 tabular-nums tracking-tight",
					tone === "success" && "text-success-base",
					tone === "warning" && "text-warning-base",
					tone === "error" && "text-error-base",
					tone === "default" && "text-text-strong-950",
				)}
			>
				{value}
			</span>
			{delta || hint ? (
				<span className="flex min-w-0 flex-wrap items-center gap-x-1.5 text-paragraph-xs text-text-soft-400">
					{delta}
					{hint ? <span className="truncate">{hint}</span> : null}
				</span>
			) : null}
			{children}
		</>
	);

	if (href) {
		return (
			<Link
				href={href}
				className={cn(
					TILE,
					"transition-colors hover:bg-bg-weak-50 focus-visible:bg-bg-weak-50 focus-visible:outline-none dark:focus-visible:bg-white/[0.03] dark:hover:bg-white/[0.03]",
					tone === "error" && "bg-error-lighter/40 dark:bg-error-base/[0.06]",
					className,
				)}
			>
				{body}
			</Link>
		);
	}
	return (
		<div
			className={cn(
				TILE,
				tone === "error" && "bg-error-lighter/40 dark:bg-error-base/[0.06]",
				className,
			)}
		>
			{body}
		</div>
	);
}

/** Loading placeholder with the same footprint as `MetricTile`. */
export function MetricTileSkeleton({
	className,
}: {
	className?: string;
}): ReactElement {
	return (
		<div className={cn(TILE, "gap-2", className)}>
			<Skeleton className="h-2.5 w-20 rounded" />
			<Skeleton className="h-6 w-16 rounded-lg" />
			<Skeleton className="h-3 w-24 rounded" />
		</div>
	);
}

/** Whole-section placeholder: a tile grid of skeletons. */
export function MetricSectionSkeleton({
	title,
	tiles,
	className,
}: {
	title: string;
	tiles: number;
	className?: string;
}): ReactElement {
	return (
		<SectionCard title={title}>
			<MetricTileGrid className={className}>
				{Array.from({ length: tiles }, (_, i) => (
					<MetricTileSkeleton key={i} />
				))}
			</MetricTileGrid>
		</SectionCard>
	);
}
