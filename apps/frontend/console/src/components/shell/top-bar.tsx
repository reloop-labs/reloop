"use client";

import { stripBasePath } from "@fe/console/constants/navigation";
import { usePlatformAdmin } from "@fe/console/providers/platform-admin-provider";
import { useUIStore } from "@fe/console/store/use-ui-store";
import { cn } from "@reloop/ui/cn";
import { LifeBuoy, Search } from "lucide-react";
import Link from "next/link";
import { usePathname } from "next/navigation";
import type { ReactElement } from "react";
import { useEnvironmentLabel } from "./console-brand";
import { AnimatedSidebarToggleIcon } from "./icons/animated-sidebar-toggle-icon";
import { ActionKbd } from "./keyboard-shortcuts-reveal";
import { usePlayAnimationOnHover } from "./use-play-animation-on-hover";
import { useSidebarCollapse } from "./use-sidebar-collapse";
import { UserDropdown, UserDropdownSkeleton } from "./user-dropdown";

/** Event the command menu listens for (also used by Overview quick links). */
export const OPEN_COMMAND_MENU_EVENT = "console:open-command-palette";

export function openCommandMenu(): void {
	window.dispatchEvent(new Event(OPEN_COMMAND_MENU_EVENT));
}

export const HEADER_CLASS =
	"sticky top-0 z-20 flex h-11 shrink-0 items-center justify-between border-stroke-soft-100 border-b bg-bg-white-0 pr-3 pl-3 dark:border-stroke-soft-100/40 dark:bg-black";

const headerButtonClass = cn(
	"group flex h-7 w-7 shrink-0 items-center justify-center rounded-lg text-text-sub-600 transition-colors",
	"hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/5",
);

function HamburgerIcon({ open }: { open: boolean }): ReactElement {
	return (
		<svg viewBox="0 0 16 16" fill="none" aria-hidden className="h-4 w-4">
			<path
				d="M2.5 4h11"
				stroke="currentColor"
				strokeWidth="1.5"
				strokeLinecap="round"
				className={cn(
					"origin-center transition-transform duration-200",
					open && "translate-y-[4px] rotate-45",
				)}
			/>
			<path
				d="M2.5 8h11"
				stroke="currentColor"
				strokeWidth="1.5"
				strokeLinecap="round"
				className={cn(
					"origin-center transition-opacity duration-200",
					open && "opacity-0",
				)}
			/>
			<path
				d="M2.5 12h11"
				stroke="currentColor"
				strokeWidth="1.5"
				strokeLinecap="round"
				className={cn(
					"origin-center transition-transform duration-200",
					open && "-translate-y-[4px] -rotate-45",
				)}
			/>
		</svg>
	);
}

/**
 * `collapsedFromDom`: take the arrow direction from `<html data-sidebar-collapsed>`
 * instead of store state, so SSR'd loading chrome hydrates without a mismatch.
 */
function SidebarToggleButton({
	collapsedFromDom = false,
}: {
	collapsedFromDom?: boolean;
}): ReactElement {
	const { isCollapsed, toggle } = useSidebarCollapse();
	const {
		isAnimating,
		onPointerEnter,
		onPointerLeave,
		onAnimationStart,
		onAnimationEnd,
	} = usePlayAnimationOnHover(500);

	return (
		<button
			aria-label="Toggle sidebar"
			title="Toggle sidebar (⌘B)"
			type="button"
			onClick={toggle}
			data-animating={isAnimating || undefined}
			onPointerEnter={onPointerEnter}
			onPointerLeave={onPointerLeave}
			onAnimationStart={onAnimationStart}
			onAnimationEnd={onAnimationEnd}
			className={cn(headerButtonClass, "hidden lg:flex")}
		>
			<AnimatedSidebarToggleIcon
				className={cn(
					"h-4 w-4",
					collapsedFromDom
						? "sidebar-collapsed:rotate-180"
						: isCollapsed && "rotate-180",
				)}
			/>
		</button>
	);
}

/** Mobile only: sits at the right edge, next to the drawer it opens. */
function MobileMenuButton(): ReactElement {
	const isMobileNavOpen = useUIStore((s) => s.isMobileNavOpen);
	const toggleMobileNav = useUIStore((s) => s.toggleMobileNav);

	return (
		<button
			type="button"
			onClick={toggleMobileNav}
			title="Open menu"
			aria-label={isMobileNavOpen ? "Close menu" : "Open menu"}
			aria-expanded={isMobileNavOpen}
			className={cn(headerButtonClass, "h-8 w-8 lg:hidden")}
		>
			<HamburgerIcon open={isMobileNavOpen} />
		</button>
	);
}

/** Where the dashboard has its org switcher: the console's identity + environment. */
function WorkspaceLabel(): ReactElement {
	const env = useEnvironmentLabel();
	return (
		<div className="flex min-w-0 items-center gap-2 rounded-lg px-2 py-1.5">
			<span className="flex h-5 w-5 shrink-0 items-center justify-center rounded-[6px] bg-text-strong-950 text-bg-white-0">
				<svg viewBox="0 0 16 16" fill="none" aria-hidden className="h-3 w-3">
					<path
						d="M8 1.5 2.5 3.5v4c0 3.2 2.3 5.9 5.5 7 3.2-1.1 5.5-3.8 5.5-7v-4L8 1.5Z"
						stroke="currentColor"
						strokeWidth="1.5"
						strokeLinejoin="round"
					/>
				</svg>
			</span>
			<span className="truncate font-medium text-sm text-text-strong-950">
				Reloop Admin
			</span>
			{env ? (
				<span
					className={cn(
						"hidden shrink-0 rounded-full px-2 py-0.5 font-medium text-[11px] sm:inline-flex",
						env === "Production"
							? "bg-error-base/10 text-error-base"
							: "bg-bg-weak-50 text-text-sub-600 dark:bg-white/[0.06]",
					)}
				>
					{env}
				</span>
			) : null}
		</div>
	);
}

function SearchButton(): ReactElement {
	return (
		<button
			type="button"
			onClick={openCommandMenu}
			aria-label="Search the platform"
			aria-keyshortcuts="Meta+K"
			className={cn(
				"flex h-7 items-center gap-1.5 rounded-full px-2.5 font-medium text-[12px] text-text-sub-600 transition-colors",
				"hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/5 dark:hover:text-white",
			)}
		>
			<Search className="h-3.5 w-3.5" />
			<span className="hidden sm:inline">Search</span>
			<ActionKbd className="w-auto min-w-4 px-1">⌘K</ActionKbd>
		</button>
	);
}

/** Dashboard "Help" link, repointed at the console's support inbox. */
function SupportLink({
	unreadCount = 0,
}: {
	unreadCount?: number;
}): ReactElement {
	const pathname = stripBasePath(usePathname());
	const isActive = pathname === "/support" || pathname.startsWith("/support/");
	const hasUnread = unreadCount > 0 && !isActive;
	const unreadLabel = unreadCount > 9 ? "9+" : String(unreadCount);

	return (
		<Link
			href="/support"
			title={hasUnread ? `Support (${unreadCount} unread)` : "Support inbox"}
			aria-label={
				hasUnread
					? `Go to Support, ${unreadCount} unread ${unreadCount === 1 ? "conversation" : "conversations"}`
					: "Go to Support"
			}
			aria-current={isActive ? "page" : undefined}
			className={cn(
				"flex h-7 items-center gap-1.5 rounded-full px-2.5 font-medium text-[12px] text-text-sub-600 transition-colors",
				"hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/5 dark:hover:text-white",
				(isActive || hasUnread) &&
					"bg-bg-weak-50 text-text-strong-950 dark:bg-white/5 dark:text-white",
			)}
		>
			<span className="relative flex">
				<LifeBuoy className="h-4 w-4" />
				{hasUnread ? (
					<span
						aria-hidden
						className="-top-0.5 -right-0.5 absolute flex h-2 w-2"
					>
						<span className="absolute inline-flex h-full w-full animate-ping rounded-full bg-error-base opacity-75" />
						<span className="relative inline-flex h-2 w-2 rounded-full bg-error-base ring-2 ring-bg-white-0 dark:ring-black" />
					</span>
				) : null}
			</span>
			<span className="hidden sm:inline">Support</span>
			{hasUnread ? (
				<span
					aria-hidden
					className="flex h-4 min-w-4 items-center justify-center rounded-full bg-error-base px-1 font-semibold text-[10px] text-white tabular-nums"
				>
					{unreadLabel}
				</span>
			) : null}
		</Link>
	);
}

/** Loading-chrome header: same frame and controls, no session data. */
export function TopBarSkeleton(): ReactElement {
	return (
		<div className={HEADER_CLASS}>
			<div className="flex items-center gap-1">
				<SidebarToggleButton collapsedFromDom />
				<WorkspaceLabel />
			</div>
			<div className="flex items-center gap-1.5">
				<UserDropdownSkeleton />
				<MobileMenuButton />
			</div>
		</div>
	);
}

/** Top bar for the main content column (dashboard `PageHeader` chrome). */
export function TopBar({
	supportUnread = 0,
}: {
	supportUnread?: number;
}): ReactElement {
	const { user } = usePlatformAdmin();

	return (
		<div className={HEADER_CLASS}>
			<div className="flex min-w-0 items-center gap-1">
				<SidebarToggleButton />
				<WorkspaceLabel />
			</div>

			<div className="flex items-center gap-1.5">
				<SearchButton />
				<SupportLink unreadCount={supportUnread} />
				<UserDropdown
					user={
						user
							? { name: user.name, email: user.email, image: user.image }
							: null
					}
				/>
				<MobileMenuButton />
			</div>
		</div>
	);
}
