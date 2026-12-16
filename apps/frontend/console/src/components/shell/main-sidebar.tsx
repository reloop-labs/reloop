"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { motion, useReducedMotion } from "framer-motion";
import { useTheme } from "next-themes";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useRef,
	useState,
} from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { ConsoleBrand } from "./console-brand";
import { SidebarItems } from "./sidebar-items";
import { ThemeToggle } from "./theme-toggle";
import { useSidebarCollapse } from "./use-sidebar-collapse";

const PEEK_OPEN_DELAY_MS = 60;
const PEEK_CLOSE_DELAY_MS = 120;

/**
 * Primary console sidebar, ported from the dashboard `MainSidebar`:
 * 240px expanded / 56px rail, hover-to-overlay when collapsed, ⌘B toggle.
 */
export function MainSidebar({
	supportUnread = 0,
}: {
	supportUnread?: number;
}): ReactElement {
	const { isCollapsed, toggle } = useSidebarCollapse();
	const shouldReduceMotion = useReducedMotion();

	// Collapsed rail expands on hover as an overlay (page content stays put)
	// and collapses again when the pointer leaves. Small delays keep it from
	// flashing open when the cursor merely passes over.
	const canPeek = isCollapsed;
	const [isPeeking, setIsPeeking] = useState(false);
	const peekTimerRef = useRef<ReturnType<typeof setTimeout> | null>(null);
	const clearPeekTimer = useCallback(() => {
		if (peekTimerRef.current != null) {
			clearTimeout(peekTimerRef.current);
			peekTimerRef.current = null;
		}
	}, []);
	const onRailPointerEnter = (e: React.PointerEvent): void => {
		if (!canPeek || e.pointerType === "touch") return;
		clearPeekTimer();
		peekTimerRef.current = setTimeout(
			() => setIsPeeking(true),
			PEEK_OPEN_DELAY_MS,
		);
	};
	const onRailPointerLeave = (): void => {
		clearPeekTimer();
		peekTimerRef.current = setTimeout(
			() => setIsPeeking(false),
			PEEK_CLOSE_DELAY_MS,
		);
	};
	useEffect(() => {
		if (!canPeek) {
			clearPeekTimer();
			setIsPeeking(false);
		}
	}, [canPeek, clearPeekTimer]);
	useEffect(() => clearPeekTimer, [clearPeekTimer]);

	/** Icon-only rail: collapsed and not hover-expanded. */
	const isRail = canPeek && !isPeeking;

	// Collapsed: 12px gutter centers the 32px nav items in the 56px rail.
	const railPadding = isRail ? 12 : 8;

	useHotkeys(
		"mod+b",
		(e) => {
			e.preventDefault();
			toggle();
		},
		{ enableOnFormTags: true },
	);

	return (
		<div
			className={cn(
				"sticky top-0 h-full shrink-0 transition-[width] duration-150 ease-out",
				isPeeking ? "z-40" : "z-10",
				isCollapsed ? "w-14" : "w-60",
			)}
			onPointerEnter={onRailPointerEnter}
			onPointerLeave={onRailPointerLeave}
		>
			<div
				className={cn(
					"absolute inset-y-0 left-0 flex select-none flex-col overflow-hidden border-stroke-soft-100 border-r bg-bg-white-0 transition-[width] duration-150 ease-out dark:border-stroke-soft-100/40 dark:bg-black",
					isRail ? "w-14" : "w-60",
					isPeeking && "shadow-regular-md",
				)}
			>
				<div className="flex h-full w-full flex-col">
					<div
						className={cn(
							"flex h-12 shrink-0 items-center transition-all duration-150 ease-out",
							isRail ? "w-14 justify-center px-0" : "w-full justify-start px-3",
						)}
					>
						<ConsoleBrand isRail={isRail} />
					</div>

					<div className="relative flex-1 overflow-y-auto overflow-x-hidden py-2">
						<motion.div
							initial={false}
							animate={{ paddingLeft: railPadding, paddingRight: railPadding }}
							transition={{
								duration: shouldReduceMotion ? 0 : 0.15,
								ease: "easeOut",
							}}
						>
							<SidebarItems
								isCollapsed={isRail}
								supportUnread={supportUnread}
							/>
						</motion.div>
					</div>

					<div
						className={cn(
							"mt-auto flex shrink-0 flex-col gap-2 py-3 transition-all duration-150 ease-out",
							isRail ? "w-14 items-center px-0" : "w-full px-2",
						)}
					>
						{isRail ? (
							<CollapsedThemeToggle />
						) : (
							<div className="px-1">
								<ThemeToggle />
							</div>
						)}
					</div>
				</div>
			</div>
		</div>
	);
}

/** Theme toggle for the collapsed rail. Label and icon render after mount to avoid a hydration mismatch. */
export function CollapsedThemeToggle(): ReactElement {
	const { setTheme, resolvedTheme } = useTheme();
	const [mounted, setMounted] = useState(false);

	useEffect(() => {
		setMounted(true);
	}, []);

	const nextTheme = resolvedTheme === "dark" ? "light" : "dark";
	return (
		<button
			type="button"
			onClick={() => setTheme(nextTheme)}
			className="flex h-7 w-7 items-center justify-center rounded-lg text-text-sub-600 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950 dark:text-white/60 dark:hover:bg-white/10 dark:hover:text-white"
			title={mounted ? `Switch to ${nextTheme} theme` : undefined}
			aria-label={mounted ? `Switch to ${nextTheme} theme` : "Toggle theme"}
		>
			{mounted ? (
				<Icon
					name={resolvedTheme === "dark" ? "sun" : "moon"}
					className="h-4 w-4"
				/>
			) : null}
		</button>
	);
}
