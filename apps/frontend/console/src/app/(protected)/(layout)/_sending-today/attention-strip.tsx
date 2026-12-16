"use client";

import type { Overview } from "@fe/console/components/overview/home-cards";
import { formatNumber } from "@fe/console/lib/format";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import { type ReactElement, useEffect, useState } from "react";

const STORAGE_KEY = "console:sending-today:dismissed-attention";

type Severity = Overview["attention"][number]["severity"];

/** Only the urgent items; warnings repeat what the table already shows. */
function isUrgent(severity: Severity): boolean {
	return severity === "critical";
}

function readDismissed(): string | null {
	try {
		return window.sessionStorage.getItem(STORAGE_KEY);
	} catch {
		return null;
	}
}

function writeDismissed(value: string): void {
	try {
		window.sessionStorage.setItem(STORAGE_KEY, value);
	} catch {
		// Storage blocked; dismissal lasts until reload.
	}
}

/**
 * One compact strip of urgent `/overview` attention items. Dismissing hides
 * it until the set of items (or their counts) changes.
 */
export function AttentionStrip({
	items,
}: {
	items: Overview["attention"] | undefined;
}): ReactElement | null {
	const urgent = (items ?? []).filter((item) => isUrgent(item.severity));
	const signature = urgent.map((item) => `${item.id}:${item.count}`).join(",");
	const [dismissed, setDismissed] = useState<string | null>(null);

	useEffect(() => {
		setDismissed(readDismissed());
	}, []);

	if (urgent.length === 0 || dismissed === signature) return null;

	return (
		<section
			aria-label="Needs attention"
			className="flex items-center gap-3 rounded-xl border border-error-base/25 bg-error-base/[0.06] px-3.5 py-2 text-[13px]"
		>
			<Icon name="alert-octagon" className="h-4 w-4 shrink-0 text-error-base" />
			<span className="shrink-0 font-medium text-text-strong-950">
				Needs attention
			</span>
			<div className="flex min-w-0 flex-1 flex-wrap items-center gap-x-3 gap-y-1">
				{urgent.map((item) => (
					<Link
						key={item.id}
						href={item.href}
						title={item.description}
						className="inline-flex items-center gap-1 text-text-sub-600 underline decoration-dotted underline-offset-2 transition-colors hover:text-text-strong-950"
					>
						{item.title}
						<span className="font-medium text-error-base tabular-nums">
							{formatNumber(item.count)}
						</span>
					</Link>
				))}
			</div>
			<button
				type="button"
				aria-label="Dismiss"
				onClick={() => {
					setDismissed(signature);
					writeDismissed(signature);
				}}
				className="shrink-0 rounded-md p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/[0.06]"
			>
				<Icon name="cross" className="h-3.5 w-3.5" />
			</button>
		</section>
	);
}
