"use client";

import { ImpersonationBanner } from "@fe/console/components/impersonation-banner";
import { useSupportUnread } from "@fe/console/hooks/use-support-unread";
import { PlatformAdminProvider } from "@fe/console/providers/platform-admin-provider";
import { useUIStore } from "@fe/console/store/use-ui-store";
import { cn } from "@reloop/ui/cn";
import { usePathname } from "next/navigation";
import { type ReactElement, type ReactNode, useEffect } from "react";
import { CommandMenuGlobal } from "./command-menu";
import { CommandMenuProvider } from "./command-menu-context";
import { KeyboardShortcutsRevealListener } from "./keyboard-shortcuts-reveal";
import { ConsoleLoadingChrome } from "./loading-chrome";
import { MainSidebar } from "./main-sidebar";
import { MobileSidebarSheet } from "./mobile-sidebar-sheet";
import { TopBar } from "./top-bar";

/**
 * Routes that own their whole content area (fixed-height, internal scroll
 * panes) instead of scrolling inside the padded page container.
 */
const FULL_BLEED_PREFIXES = ["/support"];

function isFullBleed(pathname: string | null): boolean {
	if (!pathname) return false;
	return FULL_BLEED_PREFIXES.some(
		(p) => pathname === p || pathname.startsWith(`${p}/`),
	);
}

function ShellFrame({ children }: { children: ReactNode }): ReactElement {
	const pathname = usePathname();
	const isMobileNavOpen = useUIStore((s) => s.isMobileNavOpen);
	const setMobileNavOpen = useUIStore((s) => s.setMobileNavOpen);
	// One subscription for the whole shell (sidebar badge, header, mobile nav).
	const { unreadCount } = useSupportUnread();
	const fullBleed = isFullBleed(pathname);

	useEffect(() => {
		void pathname;
		setMobileNavOpen(false);
	}, [pathname, setMobileNavOpen]);

	return (
		<div className="flex h-dvh flex-col overflow-hidden bg-bg-white-0 dark:bg-black">
			<ImpersonationBanner />
			<div className="relative flex min-h-0 flex-1 overflow-hidden">
				<div className="hidden shrink-0 lg:flex">
					<MainSidebar supportUnread={unreadCount} />
				</div>
				<MobileSidebarSheet
					isOpen={isMobileNavOpen}
					onClose={() => setMobileNavOpen(false)}
					supportUnread={unreadCount}
				/>
				<main className="relative flex min-w-0 flex-1 flex-col overflow-hidden">
					<TopBar supportUnread={unreadCount} />
					{/* Pages scroll here inside the padded container. Full-bleed routes
					    (FULL_BLEED_PREFIXES) get an unpadded, non-scrolling flex area
					    and manage their own panes. */}
					<div
						id="console-scroll-root"
						className={cn(
							"min-h-0 flex-1",
							fullBleed
								? "flex flex-col overflow-hidden"
								: "overflow-y-auto p-5 md:p-7",
						)}
					>
						{children}
					</div>
				</main>
			</div>
			<CommandMenuGlobal />
		</div>
	);
}

/**
 * Authenticated console chrome, ported from the dashboard `DashboardShell`:
 * collapsible sidebar, h-11 top bar, ⌘K menu, Space-to-reveal shortcuts.
 */
export function ConsoleShell({
	children,
}: {
	children: ReactNode;
}): ReactElement {
	return (
		<PlatformAdminProvider fallback={<ConsoleLoadingChrome />}>
			<CommandMenuProvider>
				<KeyboardShortcutsRevealListener />
				<ShellFrame>{children}</ShellFrame>
			</CommandMenuProvider>
		</PlatformAdminProvider>
	);
}
