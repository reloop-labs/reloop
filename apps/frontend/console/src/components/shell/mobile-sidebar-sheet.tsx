"use client";

import { usePlatformAdmin } from "@fe/console/providers/platform-admin-provider";
import {
	AnimatePresence,
	motion,
	type PanInfo,
	useReducedMotion,
} from "framer-motion";
import { type ReactElement, useEffect } from "react";
import { ConsoleBrand } from "./console-brand";
import { SidebarItems } from "./sidebar-items";
import { ThemeToggle } from "./theme-toggle";
import { UserAvatar } from "./user-avatar";

const DRAWER_TRANSITION = { duration: 0.28, ease: [0.32, 0.72, 0, 1] } as const;

/**
 * Mobile navigation: a 90%-wide panel that slides in from the right, next
 * to the hamburger. Renders the desktop sidebar's own rows so spacing matches.
 */
export function MobileSidebarSheet({
	isOpen,
	onClose,
	supportUnread = 0,
}: {
	isOpen: boolean;
	onClose: () => void;
	supportUnread?: number;
}): ReactElement {
	const shouldReduceMotion = useReducedMotion();
	const { user } = usePlatformAdmin();

	// Prevent background scroll when the menu is open
	useEffect(() => {
		if (!isOpen) return;
		const originalOverflow = document.body.style.overflow;
		document.body.style.overflow = "hidden";
		return () => {
			document.body.style.overflow = originalOverflow;
		};
	}, [isOpen]);

	useEffect(() => {
		if (!isOpen) return;
		const onKeyDown = (e: KeyboardEvent): void => {
			if (e.key === "Escape") onClose();
		};
		window.addEventListener("keydown", onKeyDown);
		return () => window.removeEventListener("keydown", onKeyDown);
	}, [isOpen, onClose]);

	// Route changes close the menu (shell effect); this also covers tapping
	// the page you're already on.
	const handleNavClick = (e: React.MouseEvent): void => {
		if ((e.target as HTMLElement).closest("a")) onClose();
	};

	// Swipe right to dismiss: past a quarter of the panel, or a quick flick.
	const handleDragEnd = (
		_event: MouseEvent | TouchEvent | PointerEvent,
		info: PanInfo,
	): void => {
		if (
			info.offset.x > window.innerWidth * 0.9 * 0.25 ||
			info.velocity.x > 500
		) {
			onClose();
		}
	};

	return (
		<AnimatePresence>
			{isOpen && (
				<>
					<motion.div
						key="mobile-nav-backdrop"
						aria-hidden
						className="fixed inset-0 z-[90] bg-black/60 lg:hidden"
						initial={{ opacity: 0 }}
						animate={{ opacity: 1 }}
						exit={{ opacity: 0 }}
						transition={{ duration: 0.2 }}
						onClick={onClose}
					/>
					<motion.div
						key="mobile-nav"
						role="dialog"
						aria-modal="true"
						aria-label="Navigation menu"
						drag="x"
						dragDirectionLock
						dragConstraints={{ left: 0, right: 0 }}
						dragElastic={{ left: 0, right: 1 }}
						dragSnapToOrigin
						onDragEnd={handleDragEnd}
						initial={shouldReduceMotion ? { opacity: 0 } : { x: "100%" }}
						animate={shouldReduceMotion ? { opacity: 1 } : { x: 0 }}
						exit={shouldReduceMotion ? { opacity: 0 } : { x: "100%" }}
						transition={
							shouldReduceMotion ? { duration: 0.15 } : DRAWER_TRANSITION
						}
						className="fixed inset-y-0 right-0 z-[100] flex w-[90%] select-none flex-col border-stroke-soft-100 border-l bg-bg-white-0 lg:hidden dark:border-stroke-soft-100/40 dark:bg-black"
					>
						<div className="flex h-12 shrink-0 items-center justify-between border-stroke-soft-100 border-b px-3 dark:border-stroke-soft-100/40">
							<ConsoleBrand />
							<button
								type="button"
								onClick={onClose}
								aria-label="Close menu"
								className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg text-text-strong-950 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/5"
							>
								<svg
									viewBox="0 0 16 16"
									fill="none"
									aria-hidden
									className="h-4 w-4"
								>
									<path
										d="M4 4l8 8M12 4l-8 8"
										stroke="currentColor"
										strokeWidth="1.5"
										strokeLinecap="round"
									/>
								</svg>
							</button>
						</div>
						<div
							className="relative flex-1 overflow-y-auto overflow-x-hidden overscroll-contain px-2 py-2"
							onClick={handleNavClick}
						>
							<SidebarItems supportUnread={supportUnread} />
						</div>

						<div className="flex shrink-0 flex-col gap-2 px-2 pt-3 pb-[max(0.75rem,env(safe-area-inset-bottom))]">
							<div className="px-1">
								<ThemeToggle />
							</div>
							{user ? (
								<div className="flex items-center gap-2.5 rounded-lg px-2.5 py-2">
									<UserAvatar
										name={user.name}
										email={user.email}
										image={user.image}
										size="32"
									/>
									<div className="min-w-0 flex-1">
										<p className="truncate font-medium text-[13px] text-text-strong-950">
											{user.name || "Platform admin"}
										</p>
										<p className="truncate text-[12px] text-text-sub-600">
											{user.email}
										</p>
									</div>
								</div>
							) : null}
						</div>
					</motion.div>
				</>
			)}
		</AnimatePresence>
	);
}
