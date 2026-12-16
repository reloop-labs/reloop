"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { ReactElement } from "react";
import { dataTableToolbarControlClassName } from "./toolbar-control";

/**
 * Toolbar chip for a scope set by a deep link (e.g. `?organizationId=`):
 * shows the label + id, links to the entity, and clears with the ×.
 */
export function ScopeChip({
	label,
	value,
	href,
	onClear,
	mono = true,
}: {
	/** "Org", "User". */
	label: string;
	value: string;
	/** Monospace value (IDs). Turn off for names and dates. */
	mono?: boolean;
	/** Opens the entity (hub page). */
	href?: string;
	onClear: () => void;
}): ReactElement {
	return (
		<span className={cn(dataTableToolbarControlClassName, "gap-1 pr-1 pl-2.5")}>
			<span className="text-text-soft-400">{label}</span>
			{href ? (
				<Link
					href={href}
					title={`Open ${label.toLowerCase()} hub`}
					className={cn(
						"max-w-[140px] truncate text-text-strong-950 underline decoration-dotted underline-offset-2",
						mono ? "font-mono text-[11px]" : "font-medium text-[12px]",
					)}
				>
					{value}
				</Link>
			) : (
				<span
					className={cn(
						"max-w-[140px] truncate text-text-strong-950",
						mono ? "font-mono text-[11px]" : "font-medium text-[12px]",
					)}
				>
					{value}
				</span>
			)}
			<button
				type="button"
				onClick={onClear}
				aria-label={`Clear ${label.toLowerCase()} filter`}
				className="ml-0.5 rounded-md p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/[0.06]"
			>
				<Icon name="cross" className="h-3 w-3" />
			</button>
		</span>
	);
}
