import { cn } from "@reloop/ui/cn";
import type { ReactElement, ReactNode } from "react";

/** Centered page column used by kit pages (the shell already pads the scroll area). */
export function PageContainer({
	children,
	className,
}: {
	children: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<div
			className={cn("mx-auto w-full max-w-[1280px] space-y-5 pb-8", className)}
		>
			{children}
		</div>
	);
}

/**
 * List page title row (dashboard `*-list-header`): 26px title with optional
 * meta chip and description on the left, actions (buttons with `ActionKbd`)
 * on the right.
 */
export function PageHeader({
	title,
	description,
	meta,
	actions,
	className,
}: {
	title: ReactNode;
	description?: ReactNode;
	/** Inline next to the title, e.g. a count chip. */
	meta?: ReactNode;
	actions?: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<div
			className={cn(
				"flex flex-wrap items-center justify-between gap-x-4 gap-y-3 pt-2 sm:flex-nowrap sm:items-start",
				className,
			)}
		>
			<div className="min-w-0 space-y-1">
				<div className="flex flex-wrap items-center gap-2.5">
					<h1 className="font-semibold text-[26px] text-text-strong-950 tracking-tight">
						{title}
					</h1>
					{meta}
				</div>
				{description ? (
					<p className="max-w-2xl text-[13px] text-text-sub-600 leading-relaxed">
						{description}
					</p>
				) : null}
			</div>
			{actions ? (
				<div className="ml-auto flex shrink-0 items-center gap-2">
					{actions}
				</div>
			) : null}
		</div>
	);
}

/** Small neutral pill for counts next to a title. */
export function CountChip({ children }: { children: ReactNode }): ReactElement {
	return (
		<span className="rounded-full bg-bg-weak-50 px-2.5 py-0.5 font-medium text-[12px] text-text-sub-600 tabular-nums dark:bg-white/[0.06]">
			{children}
		</span>
	);
}
