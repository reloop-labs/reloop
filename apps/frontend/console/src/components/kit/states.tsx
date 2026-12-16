import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import type { ReactElement, ReactNode } from "react";

/**
 * Empty list state (dashboard api-keys `EmptyState`). Pass `onClearFilters`
 * when filters are active so the CTA clears them instead.
 */
export function EmptyState({
	icon = "search",
	title,
	description,
	action,
	onClearFilters,
}: {
	icon?: string;
	title: string;
	description?: ReactNode;
	action?: ReactNode;
	onClearFilters?: () => void;
}): ReactElement {
	return (
		<div className="flex flex-col items-center px-6 py-12 text-center dark:bg-bg-weak-50/30">
			<div className="mb-4 flex items-center justify-center">
				<Icon name={icon} className="h-8 w-8 text-text-sub-600" />
			</div>
			<h3 className="mb-2 font-semibold text-text-strong-950 text-xl">
				{title}
			</h3>
			{description ? (
				<p className="mx-auto mb-6 max-w-80 text-balance font-medium text-[12px] text-text-sub-600">
					{description}
				</p>
			) : null}
			{onClearFilters ? (
				<Button.Root
					type="button"
					variant="neutral"
					mode="stroke"
					size="small"
					onClick={onClearFilters}
					className="gap-1.5 rounded-xl"
				>
					<Icon name="cross-circle" className="h-4 w-4 text-text-sub-600" />
					Clear filters
				</Button.Root>
			) : (
				action
			)}
		</div>
	);
}

/** Inline error for a failed list/detail load, with optional retry. */
export function ErrorState({
	title = "Something went wrong",
	description,
	onRetry,
}: {
	title?: string;
	description?: ReactNode;
	onRetry?: () => void;
}): ReactElement {
	return (
		<div
			role="alert"
			className="flex flex-col items-center justify-center gap-2 px-6 py-12 text-center"
		>
			<Icon name="alert-circle" className="h-8 w-8 text-error-base" />
			<p className="font-medium text-[14px] text-text-strong-950">{title}</p>
			{description ? (
				<p className="max-w-sm text-[12px] text-text-sub-600">{description}</p>
			) : null}
			{onRetry ? (
				<Button.Root
					type="button"
					variant="neutral"
					mode="stroke"
					size="small"
					onClick={onRetry}
					className="mt-2 gap-1.5 rounded-xl"
				>
					<Icon name="rotate-cw" className="h-4 w-4 text-text-sub-600" />
					Try again
				</Button.Root>
			) : null}
		</div>
	);
}
