"use client";

import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { type ReactElement, useEffect, useRef, useState } from "react";
import { toast } from "sonner";

/** Tiny inline copy button for IDs: swaps to a check for a moment after copying. */
export function CopyIconButton({
	value,
	label,
	className,
}: {
	value: string;
	/** What is copied, e.g. "Message ID" (toast + tooltip). */
	label: string;
	className?: string;
}): ReactElement {
	const [copied, setCopied] = useState(false);
	const timer = useRef<ReturnType<typeof setTimeout> | null>(null);

	useEffect(
		() => () => {
			if (timer.current) clearTimeout(timer.current);
		},
		[],
	);

	return (
		<button
			type="button"
			onClick={async () => {
				try {
					await navigator.clipboard.writeText(value);
					setCopied(true);
					toast.success(`${label} copied`);
					if (timer.current) clearTimeout(timer.current);
					timer.current = setTimeout(() => setCopied(false), 1600);
				} catch {
					toast.error("Failed to copy");
				}
			}}
			className={cn(
				"shrink-0 rounded p-1 text-text-soft-400 transition-colors hover:bg-bg-weak-50 hover:text-text-strong-950 dark:hover:bg-white/[0.06]",
				className,
			)}
			title={`Copy ${label}`}
			aria-label={`Copy ${label}`}
		>
			<Icon
				name={copied ? "check" : "copy"}
				className={cn("h-3 w-3", copied && "text-success-base")}
			/>
		</button>
	);
}
