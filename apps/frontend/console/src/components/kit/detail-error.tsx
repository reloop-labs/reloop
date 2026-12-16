"use client";

import type { ReactElement, ReactNode } from "react";
import { AnimatedBackButton } from "./animated-back-button";
import { ErrorState } from "./states";

/**
 * Failed-load / not-found screen for a detail route: the same back button
 * `DetailLayout` shows, then a bordered error with optional retry.
 */
export function DetailError({
	backHref,
	backLabel,
	title,
	description,
	onRetry,
}: {
	backHref: string;
	backLabel: string;
	title: string;
	description?: ReactNode;
	onRetry?: () => void;
}): ReactElement {
	return (
		<div className="mx-auto w-full max-w-[1280px] pb-8">
			<div className="-ml-0.5 mb-3">
				<AnimatedBackButton
					label={backLabel}
					fallbackHref={backHref}
					shortcut="esc"
				/>
			</div>
			<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
				<ErrorState title={title} description={description} onRetry={onRetry} />
			</div>
		</div>
	);
}
