"use client";

import {
	ADMIN_NAV_GROUPS,
	getActiveNavHref,
	stripBasePath,
} from "@fe/console/constants/navigation";
import { cn } from "@reloop/ui/cn";
import { usePathname } from "next/navigation";
import { type ReactElement, useRef, useState } from "react";
import { AnimatedHoverBackground } from "./animated-hover-background";
import { ShortcutHint } from "./keyboard-shortcuts-reveal";
import { SidebarNavIcon } from "./sidebar-nav-icon";
import { SidebarNavLink } from "./sidebar-nav-link";
import { SidebarSectionHeader } from "./sidebar-section-header";
import { useSidebarHoverBox } from "./use-sidebar-hover-box";

/** Unread badge on the Support row: count when expanded, dot on the rail. */
function UnreadBadge({
	count,
	isCollapsed,
}: {
	count: number;
	isCollapsed: boolean;
}): ReactElement | null {
	if (count <= 0) return null;
	if (isCollapsed) {
		return (
			<span
				aria-hidden
				className="absolute top-1 right-1 h-2 w-2 rounded-full bg-error-base ring-2 ring-bg-white-0 dark:ring-black"
			/>
		);
	}
	return (
		<span className="flex h-4 min-w-4 shrink-0 items-center justify-center rounded-full bg-error-base px-1 font-semibold text-[10px] text-white tabular-nums">
			{count > 99 ? "99+" : count}
		</span>
	);
}

/** Console nav rows: dashboard row chrome (h-8, 13px, sliding hover pill). */
export function SidebarItems({
	isCollapsed = false,
	supportUnread = 0,
}: {
	isCollapsed?: boolean;
	supportUnread?: number;
}): ReactElement {
	const [hoveredEl, setHoveredEl] = useState<HTMLElement | undefined>(
		undefined,
	);
	const [containerEl, setContainerEl] = useState<HTMLElement | null>(null);
	const navRefs = useRef<Record<string, HTMLAnchorElement | null>>({});
	const pathname = stripBasePath(usePathname());
	const activeHref = getActiveNavHref(pathname);

	const activeEl = activeHref
		? (navRefs.current[activeHref] ?? undefined)
		: undefined;
	const currentEl = hoveredEl ?? activeEl;
	const hoverBox = useSidebarHoverBox(
		currentEl,
		containerEl,
		`${isCollapsed}:${activeHref}`,
	);

	return (
		<nav
			ref={setContainerEl}
			aria-label="Console"
			className={cn(
				"relative flex w-full flex-col",
				isCollapsed && "items-start",
			)}
			onPointerLeave={() => setHoveredEl(undefined)}
		>
			{ADMIN_NAV_GROUPS.map((group, groupIndex) => (
				<div
					key={group.label}
					className={cn(
						"flex flex-col",
						isCollapsed ? "items-start" : "w-full",
					)}
				>
					<SidebarSectionHeader
						label={group.label}
						isCollapsed={isCollapsed}
						isFirst={groupIndex === 0}
					/>
					{group.items.map((item) => {
						const isActive = activeHref === item.href;
						const unread = item.href === "/support" ? supportUnread : 0;
						return (
							<SidebarNavLink
								key={item.href}
								href={item.href}
								ref={(el) => {
									navRefs.current[item.href] = el;
								}}
								aria-current={isActive ? "page" : undefined}
								onPointerEnter={() =>
									setHoveredEl(navRefs.current[item.href] ?? undefined)
								}
								className={cn(
									"relative z-10 flex h-8 items-center rounded-lg transition-all duration-150 ease-out",
									isCollapsed
										? "w-8 justify-start overflow-hidden px-2"
										: "w-full justify-start gap-2.5 px-2.5",
								)}
								title={
									isCollapsed
										? item.shortcut
											? `${item.label} (${item.shortcut.label})`
											: item.label
										: item.description
								}
							>
								<span
									className={cn(
										"flex min-w-0 items-center",
										isCollapsed
											? "justify-center"
											: "flex-1 justify-between gap-2.5",
									)}
								>
									<span className="flex min-w-0 items-center gap-2.5">
										<SidebarNavIcon name={item.iconName} isActive={isActive} />
										<span
											aria-hidden={isCollapsed || undefined}
											className={cn(
												"truncate font-medium text-[13px] transition-[color,opacity] duration-150 ease-out",
												isCollapsed && "opacity-0",
												isActive
													? "text-text-strong-950"
													: "text-text-sub-600 group-hover:text-text-strong-950",
											)}
										>
											{item.label}
										</span>
									</span>
									{!isCollapsed ? (
										<span className="flex shrink-0 items-center gap-1">
											<UnreadBadge count={unread} isCollapsed={false} />
											{item.shortcut ? (
												<ShortcutHint>{item.shortcut.label}</ShortcutHint>
											) : null}
										</span>
									) : null}
								</span>
								{isCollapsed ? (
									<UnreadBadge count={unread} isCollapsed />
								) : null}
							</SidebarNavLink>
						);
					})}
				</div>
			))}

			<AnimatedHoverBackground
				box={hoverBox}
				className="!bg-neutral-alpha-10"
			/>
		</nav>
	);
}
