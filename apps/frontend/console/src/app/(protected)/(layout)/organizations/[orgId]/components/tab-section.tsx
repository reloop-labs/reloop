import { cn } from "@reloop/ui/cn";
import type { ReactElement, ReactNode } from "react";

/** Heading row above a hub tab's table: title, description, actions. */
export function TabSection({
	title,
	description,
	actions,
	children,
	className,
}: {
	title: ReactNode;
	description?: ReactNode;
	actions?: ReactNode;
	children: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<section className={cn("space-y-3", className)}>
			<div className="flex flex-wrap items-end justify-between gap-x-4 gap-y-2">
				<div className="min-w-0">
					<h2 className="font-semibold text-[15px] text-text-strong-950 tracking-tight">
						{title}
					</h2>
					{description ? (
						<p className="mt-0.5 text-[12px] text-text-sub-600">
							{description}
						</p>
					) : null}
				</div>
				{actions ? (
					<div className="flex shrink-0 items-center gap-2">{actions}</div>
				) : null}
			</div>
			{children}
		</section>
	);
}

export {
	SectionButton,
	SectionLink,
} from "@fe/console/components/kit/section-card";
