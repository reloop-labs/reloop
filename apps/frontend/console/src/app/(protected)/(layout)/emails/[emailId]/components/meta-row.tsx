"use client";

import { cn } from "@reloop/ui/cn";

export function MetaRow({
	label,
	children,
	labelWidth = "w-24",
}: {
	label: string;
	children: React.ReactNode;
	labelWidth?: string;
}): React.JSX.Element {
	return (
		<div className="flex items-start gap-4">
			<span
				className={cn(
					"flex-shrink-0 font-medium text-paragraph-sm text-text-sub-600",
					labelWidth,
				)}
			>
				{label}
			</span>
			<div className="min-w-0 flex-1 font-medium text-paragraph-sm text-text-strong-950">
				{children}
			</div>
		</div>
	);
}
