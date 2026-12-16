import { cn } from "@reloop/ui/cn";
import type { ReactElement, ReactNode } from "react";

/**
 * Bordered monospace panel for message sources (HTML, plain text, raw MIME,
 * JSON): small label and actions on top, scrolling `<pre>` below.
 */
export function CodePanel({
	label,
	actions,
	children,
	wrap = "break-all",
	className,
	preClassName,
}: {
	/** Mono caption, e.g. "text/html". */
	label?: ReactNode;
	/** Right-aligned buttons (copy, download). */
	actions?: ReactNode;
	children: ReactNode;
	/** `break-all` for markup/MIME, `words` for prose. */
	wrap?: "break-all" | "words";
	className?: string;
	preClassName?: string;
}): ReactElement {
	return (
		<div
			className={cn(
				"overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-weak-50/50 dark:border-stroke-soft-100/40 dark:bg-black",
				className,
			)}
		>
			{label || actions ? (
				<div className="flex items-center justify-between gap-2 border-stroke-soft-100 border-b px-4 py-2 dark:border-stroke-soft-100/40">
					<span className="truncate font-mono text-[11px] text-text-sub-600">
						{label}
					</span>
					{actions ? (
						<div className="flex shrink-0 items-center gap-2">{actions}</div>
					) : null}
				</div>
			) : null}
			<pre
				className={cn(
					"max-h-[420px] overflow-y-auto whitespace-pre-wrap p-4 font-mono text-[11px] text-text-strong-950 leading-relaxed",
					wrap === "break-all" ? "break-all" : "break-words",
					preClassName,
				)}
			>
				{children}
			</pre>
		</div>
	);
}
