import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { ReactElement, ReactNode } from "react";
import { HomeCardHeader, HomeCardShell } from "./stat-card";

/**
 * Titled dashboard-home card: title (+ inline description) and an optional
 * action in the soft header, content in the inner panel. Used by Overview
 * and the hub Overview tabs.
 */
export function SectionCard({
	title,
	description,
	action,
	children,
	className,
	innerClassName,
}: {
	title: ReactNode;
	description?: ReactNode;
	action?: ReactNode;
	children: ReactNode;
	className?: string;
	innerClassName?: string;
}): ReactElement {
	return (
		<HomeCardShell
			className={className}
			innerClassName={innerClassName}
			header={
				<HomeCardHeader className="flex-wrap gap-y-1">
					<div className="flex min-w-0 items-baseline gap-2">
						<h2 className="font-medium text-[13px] text-text-strong-950">
							{title}
						</h2>
						{description ? (
							<span className="truncate text-[12px] text-text-soft-400">
								{description}
							</span>
						) : null}
					</div>
					{action ? <div className="shrink-0">{action}</div> : null}
				</HomeCardHeader>
			}
		>
			{children}
		</HomeCardShell>
	);
}

const SECTION_LINK =
	"inline-flex shrink-0 items-center gap-1 font-medium text-[12px] text-text-sub-600 transition-colors hover:text-text-strong-950";

/** "View all →" link for a section header. */
export function SectionLink({
	href,
	children,
}: {
	href: string;
	children: ReactNode;
}): ReactElement {
	return (
		<Link href={href} className={SECTION_LINK}>
			{children}
			<Icon name="arrow-right" className="h-3 w-3" />
		</Link>
	);
}

/** Text button with the same look as `SectionLink` (e.g. switch tab). */
export function SectionButton({
	onClick,
	children,
}: {
	onClick: () => void;
	children: ReactNode;
}): ReactElement {
	return (
		<button type="button" onClick={onClick} className={SECTION_LINK}>
			{children}
			<Icon name="arrow-right" className="h-3 w-3" />
		</button>
	);
}
