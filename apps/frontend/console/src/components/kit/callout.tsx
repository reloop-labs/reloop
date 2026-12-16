import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import type { ReactElement, ReactNode } from "react";

export type CalloutTone =
	| "neutral"
	| "information"
	| "success"
	| "warning"
	| "error";

const TONE: Record<
	CalloutTone,
	{ frame: string; icon: string; title: string; defaultIcon: string }
> = {
	neutral: {
		frame:
			"border-stroke-soft-100 bg-bg-weak-50/60 dark:border-stroke-soft-100/40 dark:bg-white/[0.03]",
		icon: "text-text-sub-600",
		title: "text-text-strong-950",
		defaultIcon: "info-outline",
	},
	information: {
		frame:
			"border-information-base/25 bg-information-base/[0.06] dark:border-information-base/30 dark:bg-information-base/10",
		icon: "text-information-base",
		title: "text-text-strong-950",
		defaultIcon: "info-outline",
	},
	success: {
		frame:
			"border-success-base/25 bg-success-base/[0.06] dark:border-success-base/30 dark:bg-success-base/10",
		icon: "text-success-base",
		title: "text-text-strong-950",
		defaultIcon: "check-circle",
	},
	warning: {
		frame:
			"border-warning-base/25 bg-warning-base/[0.06] dark:border-warning-base/30 dark:bg-warning-base/10",
		icon: "text-warning-base",
		title: "text-text-strong-950",
		defaultIcon: "alert-triangle",
	},
	error: {
		frame:
			"border-error-base/25 bg-error-base/[0.06] dark:border-error-base/30 dark:bg-error-base/10",
		icon: "text-error-base",
		title: "text-error-base",
		defaultIcon: "alert-circle",
	},
};

/**
 * Tinted notice strip (suspect flags, sending pauses, warm-up caps): icon,
 * title, body and optional actions on the right. Uses status tokens only.
 */
export function Callout({
	tone = "neutral",
	icon,
	title,
	children,
	actions,
	className,
}: {
	tone?: CalloutTone;
	/** Sprite icon name; defaults per tone. Pass `null` to hide. */
	icon?: string | null;
	title: ReactNode;
	children?: ReactNode;
	actions?: ReactNode;
	className?: string;
}): ReactElement {
	const t = TONE[tone];
	const iconName = icon === undefined ? t.defaultIcon : icon;
	return (
		<div
			role={tone === "error" || tone === "warning" ? "alert" : undefined}
			className={cn(
				"flex flex-wrap items-start justify-between gap-3 rounded-2xl border px-4 py-3.5 text-[13px]",
				t.frame,
				className,
			)}
		>
			<div className="flex min-w-0 flex-1 items-start gap-3">
				{iconName ? (
					<Icon
						name={iconName}
						className={cn("mt-0.5 h-4 w-4 shrink-0", t.icon)}
					/>
				) : null}
				<div className="min-w-0 flex-1">
					<p className={cn("font-semibold text-[13px]", t.title)}>{title}</p>
					{children ? (
						<div className="mt-0.5 text-[12px] text-text-sub-600 leading-relaxed">
							{children}
						</div>
					) : null}
				</div>
			</div>
			{actions ? (
				<div className="flex shrink-0 items-center gap-2">{actions}</div>
			) : null}
		</div>
	);
}
