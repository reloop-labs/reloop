"use client";

import { cn } from "@reloop/ui/cn";
import { Logo } from "@reloop/ui/logo";
import { type ReactElement, useEffect, useState } from "react";

/** Best-effort environment label from the host (no env var needed). */
function environmentFromHost(hostname: string): string {
	if (
		hostname === "localhost" ||
		hostname === "127.0.0.1" ||
		hostname.endsWith(".local.reloop.sh") ||
		hostname === "local.reloop.sh"
	) {
		return "Local";
	}
	if (hostname === "reloop.sh" || hostname === "www.reloop.sh") {
		return "Production";
	}
	const first = hostname.split(".")[0] ?? "";
	return first ? first.charAt(0).toUpperCase() + first.slice(1) : "Admin";
}

/** Resolved after mount so SSR markup and the first client render match. */
export function useEnvironmentLabel(): string | null {
	const [label, setLabel] = useState<string | null>(null);
	useEffect(() => {
		setLabel(environmentFromHost(window.location.hostname));
	}, []);
	return label;
}

/**
 * Sidebar brand row. In place of the dashboard's "Beta" pill the console
 * shows that this is the admin app, plus the environment it is pointed at.
 */
export function ConsoleBrand({
	isRail = false,
}: {
	isRail?: boolean;
}): ReactElement {
	const env = useEnvironmentLabel();
	if (isRail) {
		return (
			<a
				href="/console"
				aria-label="Reloop Admin"
				className="flex items-center justify-center"
			>
				<Logo className="h-7 w-7 shrink-0" />
			</a>
		);
	}
	return (
		<a
			href="/console"
			aria-label="Reloop Admin"
			className="flex min-w-0 items-center gap-2 overflow-hidden whitespace-nowrap"
		>
			<Logo className="-ml-1 h-8 w-8 shrink-0" />
			<p className="font-semibold text-text-strong-950">Reloop</p>
			<span className="inline-flex items-center rounded-full bg-bg-weak-50 px-2 py-0.5 font-bold text-[8px] text-text-sub-600 uppercase tracking-wide dark:bg-white/[0.06]">
				Admin
			</span>
			{env ? (
				<span
					className={cn(
						"inline-flex items-center rounded-full px-2 py-0.5 font-bold text-[8px] uppercase tracking-wide",
						env === "Production"
							? "bg-error-base/10 text-error-base"
							: "bg-bg-weak-50 text-text-soft-400 dark:bg-white/[0.04]",
					)}
				>
					{env}
				</span>
			) : null}
		</a>
	);
}
