"use client";

import { SIDEBAR_COLLAPSED_KEY } from "@fe/console/components/shell/sidebar-collapsed-script";
import { create } from "zustand";

interface UIState {
	/** False until the saved rail state has been read on the client. */
	hasHydratedSidebar: boolean;
	isSidebarCollapsed: boolean;
	hydrateSidebar: () => void;
	setIsSidebarCollapsed: (value: boolean) => void;
	toggleSidebarCollapse: () => void;
	/** In-context keyboard hints, revealed while Space is held. */
	isShortcutsRevealed: boolean;
	setShortcutsRevealed: (value: boolean) => void;
	/** Phone/tablet overlay nav, not persisted. */
	isMobileNavOpen: boolean;
	setMobileNavOpen: (value: boolean) => void;
	toggleMobileNav: () => void;
}

function readSidebarCollapsed(): boolean {
	try {
		return localStorage.getItem(SIDEBAR_COLLAPSED_KEY) === "1";
	} catch {
		return false;
	}
}

/** Persist and mirror onto <html> so loading chrome keeps the same width. */
function persistSidebarCollapsed(value: boolean): void {
	try {
		localStorage.setItem(SIDEBAR_COLLAPSED_KEY, value ? "1" : "0");
		if (value) {
			document.documentElement.dataset.sidebarCollapsed = "true";
		} else {
			delete document.documentElement.dataset.sidebarCollapsed;
		}
	} catch {
		// private mode / quota: keep in-memory state only
	}
}

/**
 * Console chrome state. Unlike the dashboard, the console shell is server
 * rendered, so the saved rail state is read after mount (`hydrateSidebar`)
 * rather than at module init, which would mismatch the SSR markup.
 */
export const useUIStore = create<UIState>((set) => ({
	hasHydratedSidebar: false,
	isSidebarCollapsed: false,
	hydrateSidebar: () =>
		set({
			isSidebarCollapsed: readSidebarCollapsed(),
			hasHydratedSidebar: true,
		}),
	setIsSidebarCollapsed: (value) => {
		persistSidebarCollapsed(value);
		set({ isSidebarCollapsed: value });
	},
	toggleSidebarCollapse: () =>
		set((state) => {
			const next = !state.isSidebarCollapsed;
			persistSidebarCollapsed(next);
			return { isSidebarCollapsed: next };
		}),
	isShortcutsRevealed: false,
	setShortcutsRevealed: (value) => set({ isShortcutsRevealed: value }),
	isMobileNavOpen: false,
	setMobileNavOpen: (value) => set({ isMobileNavOpen: value }),
	toggleMobileNav: () =>
		set((state) => ({ isMobileNavOpen: !state.isMobileNavOpen })),
}));
