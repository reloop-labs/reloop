"use client";

import { useUIStore } from "@fe/console/store/use-ui-store";
import { useEffect } from "react";

/**
 * Shared sidebar collapse state. Reads the saved value once on mount (the
 * console shell is server rendered, so it cannot be read at module init).
 */
export function useSidebarCollapse(): {
	isCollapsed: boolean;
	toggle: () => void;
	setCollapsed: (value: boolean) => void;
} {
	const isCollapsed = useUIStore((s) => s.isSidebarCollapsed);
	const hasHydrated = useUIStore((s) => s.hasHydratedSidebar);
	const hydrate = useUIStore((s) => s.hydrateSidebar);
	const toggle = useUIStore((s) => s.toggleSidebarCollapse);
	const setCollapsed = useUIStore((s) => s.setIsSidebarCollapsed);

	useEffect(() => {
		if (!hasHydrated) hydrate();
	}, [hasHydrated, hydrate]);

	return { isCollapsed, toggle, setCollapsed };
}
