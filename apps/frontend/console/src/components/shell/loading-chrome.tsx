"use client";

import {
	ADMIN_NAV_GROUPS,
	getActiveNavHref,
	stripBasePath,
} from "@fe/console/constants/navigation";
import { cn } from "@reloop/ui/cn";
import { Logo } from "@reloop/ui/logo";
import Spinner from "@reloop/ui/spinner";
import { usePathname } from "next/navigation";
import type { ReactElement } from "react";
import { CollapsedThemeToggle } from "./main-sidebar";
import { SidebarNavIcon } from "./sidebar-nav-icon";
import { ThemeToggle } from "./theme-toggle";
import { TopBarSkeleton } from "./top-bar";

/** Show only in the expanded / collapsed rail (driven by `<html data-sidebar-collapsed>`). */
const EXPANDED_ONLY = "sidebar-collapsed:hidden";
const COLLAPSED_ONLY = "hidden sidebar-collapsed:flex";

/** Mirrors `SidebarItems` row-for-row so swapping in the live nav doesn't shift anything. */
function LoadingSidebarNav(): ReactElement {
	const pathname = stripBasePath(usePathname());
	const activeHref = getActiveNavHref(pathname);

	return (
		<div className="relative flex w-full flex-col sidebar-collapsed:items-center">
			{ADMIN_NAV_GROUPS.map((group, groupIndex) => (
				<div
					key={group.label}
					className="flex sidebar-collapsed:w-auto w-full flex-col sidebar-collapsed:items-center"
				>
					<div
						className={cn(
							"px-2.5 pt-4 pb-1.5 font-semibold text-[10px] text-text-soft-400 uppercase tracking-[0.06em]",
							groupIndex === 0 && "pt-1.5",
							EXPANDED_ONLY,
						)}
					>
						{group.label}
					</div>
					{groupIndex > 0 ? (
						<div
							className={cn(
								"my-2 h-[1px] w-6 self-center bg-stroke-soft-200",
								COLLAPSED_ONLY,
							)}
						/>
					) : null}
					{group.items.map((item) => {
						const isActive = activeHref === item.href;
						return (
							<div
								key={item.href}
								className={cn(
									"relative z-10 flex h-8 w-full items-center justify-start gap-2.5 rounded-lg px-2.5",
									"sidebar-collapsed:w-8 sidebar-collapsed:justify-center sidebar-collapsed:gap-0 sidebar-collapsed:px-0",
									isActive && "bg-neutral-alpha-10",
								)}
							>
								<SidebarNavIcon name={item.iconName} isActive={isActive} />
								<span
									className={cn(
										"truncate font-medium text-[13px]",
										isActive ? "text-text-strong-950" : "text-text-sub-600",
										EXPANDED_ONLY,
									)}
								>
									{item.label}
								</span>
							</div>
						);
					})}
				</div>
			))}
		</div>
	);
}

/**
 * Static console chrome shown while the admin session resolves. Same frame
 * as the live shell (dashboard `DashboardLoadingChrome`) so nothing jumps
 * when the real sidebar mounts. Uses no session data.
 */
export function ConsoleLoadingChrome(): ReactElement {
	return (
		<div className="flex h-dvh overflow-hidden bg-bg-white-0 dark:bg-black">
			<div className="sticky top-0 z-10 hidden h-full sidebar-collapsed:w-14 w-60 flex-col overflow-hidden border-stroke-soft-100 border-r bg-bg-white-0 lg:flex dark:border-stroke-soft-100/40 dark:bg-black">
				<div className="flex h-12 sidebar-collapsed:w-14 w-full items-center justify-start sidebar-collapsed:justify-center px-3 sidebar-collapsed:px-0">
					<div
						className={cn(
							"flex items-center gap-2 overflow-hidden whitespace-nowrap",
							EXPANDED_ONLY,
						)}
					>
						<Logo className="-ml-1 h-8 w-8 shrink-0" />
						<p className="font-semibold text-text-strong-950">Reloop</p>
						<span className="inline-flex items-center rounded-full bg-bg-weak-50 px-2 py-0.5 font-bold text-[8px] text-text-sub-600 uppercase tracking-wide dark:bg-white/[0.06]">
							Admin
						</span>
					</div>
					<div className={cn("items-center justify-center", COLLAPSED_ONLY)}>
						<Logo className="h-7 w-7 shrink-0" />
					</div>
				</div>
				<div className="relative flex-1 overflow-y-auto overflow-x-hidden px-2 sidebar-collapsed:px-0 py-2">
					<LoadingSidebarNav />
				</div>
				<div className="mt-auto flex sidebar-collapsed:w-14 w-full shrink-0 flex-col sidebar-collapsed:items-center gap-2 px-2 sidebar-collapsed:px-0 py-3">
					<div className={cn("px-1", EXPANDED_ONLY)}>
						<ThemeToggle />
					</div>
					<div className={COLLAPSED_ONLY}>
						<CollapsedThemeToggle />
					</div>
				</div>
			</div>
			<main className="relative flex min-w-0 flex-1 overflow-hidden">
				<div className="flex min-w-0 flex-1 flex-col overflow-hidden">
					<TopBarSkeleton />
					<div
						className="flex flex-1 items-center justify-center text-text-strong-950"
						aria-busy="true"
						aria-live="polite"
					>
						<span className="sr-only">Loading console</span>
						<Spinner size={20} />
					</div>
				</div>
			</main>
		</div>
	);
}
