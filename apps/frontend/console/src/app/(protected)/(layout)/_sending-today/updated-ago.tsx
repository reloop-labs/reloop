"use client";

import { type ReactElement, useEffect, useState } from "react";

function label(seconds: number): string {
	if (seconds < 5) return "Updated just now";
	if (seconds < 60) return `Updated ${seconds}s ago`;
	const minutes = Math.floor(seconds / 60);
	return `Updated ${minutes}m ago`;
}

/**
 * "Updated 12s ago", ticking every second, from when the server computed
 * the numbers. When the last refresh failed it says so (on every screen
 * size), so stale numbers are never taken for live ones. Renders nothing
 * until the first load.
 */
export function UpdatedAgo({
	updatedAt,
	failed = false,
	onRetry,
}: {
	updatedAt: number | null;
	/** The latest refresh failed; the numbers shown are from before it. */
	failed?: boolean;
	onRetry?: () => void;
}): ReactElement | null {
	const [now, setNow] = useState(() => Date.now());

	useEffect(() => {
		setNow(Date.now());
		const timer = setInterval(() => setNow(Date.now()), 1000);
		return () => clearInterval(timer);
	}, []);

	if (updatedAt == null) return null;
	const seconds = Math.max(0, Math.floor((now - updatedAt) / 1000));
	if (failed) {
		return (
			<button
				type="button"
				onClick={onRetry}
				title={`${label(seconds)}. The last refresh failed.`}
				className="rounded-md text-[12px] text-warning-base underline decoration-dotted underline-offset-2 transition-opacity hover:opacity-80"
			>
				Couldn't refresh · retry
			</button>
		);
	}
	return (
		<span
			className="hidden text-[12px] text-text-soft-400 tabular-nums sm:inline"
			aria-live="off"
		>
			{label(seconds)}
		</span>
	);
}
