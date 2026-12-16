"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as TabMenuHorizontal from "@reloop/ui/tab-menu-horizontal";
import { parseAsString, useQueryState } from "nuqs";
import type { ReactElement, ReactNode } from "react";
import { AnimatedBackButton } from "./animated-back-button";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "./overflow-actions-menu";

export type DetailTab = {
	value: string;
	label: string;
	icon?: string;
	/** Small count after the label. */
	count?: number;
};

/** `?tab=` state shared by `DetailLayout` and the page that renders tab bodies. */
export function useDetailTab(
	tabs: readonly DetailTab[],
	param = "tab",
): [string, (value: string) => void] {
	const first = tabs[0]?.value ?? "";
	const [tab, setTab] = useQueryState(param, parseAsString.withDefault(first));
	const valid = tabs.some((t) => t.value === tab) ? tab : first;
	return [
		valid,
		(value: string) => void setTab(value === first ? null : value),
	];
}

/**
 * Detail page frame: animated back button, title + meta, primary actions and
 * an overflow (⋯) menu, then `?tab=` tabs. Render the active tab's body as
 * `children` (read it with `useDetailTab`).
 */
export function DetailLayout({
	backHref,
	backLabel = "Back",
	title,
	icon,
	meta,
	actions,
	overflowActions,
	tabs,
	activeTab,
	onTabChange,
	beforeTabs,
	children,
	className,
}: {
	backHref?: string;
	backLabel?: string;
	title: ReactNode;
	/** Leading avatar/icon next to the title. */
	icon?: ReactNode;
	/** Line under the title: IDs, status pills, timestamps. */
	meta?: ReactNode;
	actions?: ReactNode;
	overflowActions?: OverflowAction[];
	tabs?: readonly DetailTab[];
	activeTab?: string;
	onTabChange?: (value: string) => void;
	/** Shown on every tab between the header and the tab bar (e.g. warning callouts). */
	beforeTabs?: ReactNode;
	children: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<div className={cn("mx-auto w-full max-w-[1280px] pb-8", className)}>
			<div className="-ml-0.5 mb-3">
				<AnimatedBackButton
					label={backLabel}
					fallbackHref={backHref}
					shortcut="esc"
				/>
			</div>

			<div className="flex flex-wrap items-start justify-between gap-x-4 gap-y-3">
				<div className="flex min-w-0 flex-1 items-start gap-3">
					{icon ? <div className="shrink-0">{icon}</div> : null}
					<div className="min-w-0 flex-1">
						{typeof title === "string" || typeof title === "number" ? (
							<h1 className="truncate font-semibold text-[26px] text-text-strong-950 tracking-tight">
								{title}
							</h1>
						) : (
							// Non-text titles (e.g. a loading Skeleton) can't live in an
							// <h1>; keep the same box so the layout doesn't shift.
							<div className="flex min-h-[39px] items-center">{title}</div>
						)}
						{meta ? (
							<div className="mt-1 flex flex-wrap items-center gap-2 text-[12px] text-text-sub-600">
								{meta}
							</div>
						) : null}
					</div>
				</div>
				{actions || overflowActions?.length ? (
					<div className="ml-auto flex shrink-0 items-center gap-2">
						{actions}
						{overflowActions?.length ? (
							<OverflowActionsMenu
								actions={overflowActions}
								label="More actions"
							/>
						) : null}
					</div>
				) : null}
			</div>

			{beforeTabs ? <div className="mt-5 space-y-3">{beforeTabs}</div> : null}

			{tabs && tabs.length > 0 && activeTab !== undefined ? (
				<TabMenuHorizontal.Root
					value={activeTab}
					onValueChange={(v) => onTabChange?.(v)}
					className="mt-5"
				>
					<TabMenuHorizontal.List className="h-11 gap-5">
						{tabs.map((t) => (
							<TabMenuHorizontal.Trigger
								key={t.value}
								value={t.value}
								className="gap-1.5 font-medium text-sm"
							>
								{t.icon ? <Icon name={t.icon} className="h-4 w-4" /> : null}
								{t.label}
								{t.count != null ? (
									<span className="rounded-full bg-bg-weak-50 px-1.5 text-[11px] text-text-sub-600 tabular-nums dark:bg-white/[0.06]">
										{t.count.toLocaleString()}
									</span>
								) : null}
							</TabMenuHorizontal.Trigger>
						))}
					</TabMenuHorizontal.List>
				</TabMenuHorizontal.Root>
			) : null}

			<div className="mt-5">{children}</div>
		</div>
	);
}
