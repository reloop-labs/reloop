"use client";

import { StatusPill } from "@fe/console/components/kit/status-pill";
import { adminGet } from "@fe/console/lib/admin-api";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import { Skeleton } from "@reloop/ui/skeleton";
import { type ReactElement, useId, useState } from "react";
import useSWR from "swr";
import { useDebouncedValue } from "./use-debounced-value";

const SEARCH_DEBOUNCE_MS = 250;

export type OrgSearchResult = {
	id: string;
	name: string;
	slug: string;
	status: string;
};

type SearchResponse = { organizations: OrgSearchResult[] };

/**
 * Organization lookup against the admin `/search` endpoint: debounced input,
 * result list with arrow-key navigation, Enter to pick. With `selectedLabel`
 * set the input shows the picked org; typing clears it again.
 */
export function OrgSearchPicker({
	swrKey,
	onSelect,
	onClearSelection,
	selectedLabel,
	placeholder = "Search organizations…",
	ariaLabel = "Search organizations",
	limit = 8,
	className,
}: {
	/** First element of the SWR key, e.g. "credits-org-search". */
	swrKey: string;
	onSelect: (org: OrgSearchResult) => void;
	onClearSelection?: () => void;
	selectedLabel?: string | null;
	placeholder?: string;
	ariaLabel?: string;
	limit?: number;
	className?: string;
}): ReactElement {
	const [query, setQuery] = useState("");
	const [activeIdx, setActiveIdx] = useState(0);
	const debounced = useDebouncedValue(query, SEARCH_DEBOUNCE_MS);
	const needle = debounced.trim();
	const listId = useId();

	const { data, isLoading } = useSWR(
		needle.length >= 1 ? [swrKey, debounced] : null,
		() => adminGet<SearchResponse>("/search", { q: needle, limit }),
		{ keepPreviousData: true },
	);

	const results = data?.organizations ?? [];
	// Clamp instead of resetting in an effect: a shorter result set never
	// leaves the highlight past the end.
	const highlighted = Math.min(activeIdx, Math.max(0, results.length - 1));
	const showList = !selectedLabel && query.trim().length > 0;
	const isPending = query !== debounced || isLoading;

	const pick = (org: OrgSearchResult): void => {
		setQuery("");
		onSelect(org);
	};

	return (
		<div className={cn("space-y-2", className)}>
			<Input.Root size="small" className="rounded-xl shadow-none!">
				<Input.Wrapper>
					<Input.Icon as={Icon} name="search" size="small" />
					<Input.Input
						role="combobox"
						aria-expanded={showList}
						aria-controls={listId}
						aria-label={ariaLabel}
						placeholder={placeholder}
						value={selectedLabel ?? query}
						onChange={(e) => {
							if (selectedLabel) onClearSelection?.();
							setQuery(e.target.value);
							setActiveIdx(0);
						}}
						onKeyDown={(e) => {
							if (!showList || results.length === 0) return;
							if (e.key === "ArrowDown") {
								e.preventDefault();
								setActiveIdx(Math.min(results.length - 1, highlighted + 1));
							} else if (e.key === "ArrowUp") {
								e.preventDefault();
								setActiveIdx(Math.max(0, highlighted - 1));
							} else if (e.key === "Enter") {
								e.preventDefault();
								const org = results[highlighted];
								if (org) pick(org);
							} else if (e.key === "Escape") {
								e.preventDefault();
								setQuery("");
							}
						}}
					/>
					{selectedLabel || query ? (
						<button
							type="button"
							aria-label="Clear"
							onClick={() => {
								setQuery("");
								if (selectedLabel) onClearSelection?.();
							}}
							className="shrink-0 text-text-soft-400 transition-colors hover:text-text-strong-950"
						>
							<Icon name="cross" className="size-3.5" />
						</button>
					) : null}
				</Input.Wrapper>
			</Input.Root>

			{showList ? (
				<div
					id={listId}
					role="listbox"
					className="overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black"
				>
					{results.length > 0 ? (
						results.map((org, idx) => (
							<button
								key={org.id}
								type="button"
								role="option"
								aria-selected={idx === highlighted}
								onPointerEnter={() => setActiveIdx(idx)}
								onClick={() => pick(org)}
								className={cn(
									"flex w-full items-center justify-between gap-3 border-stroke-soft-100 border-b px-3 py-2.5 text-left last:border-b-0 dark:border-stroke-soft-100/40",
									idx === highlighted && "bg-bg-weak-50 dark:bg-white/[0.04]",
								)}
							>
								<div className="min-w-0">
									<p className="truncate font-medium text-[13px] text-text-strong-950">
										{org.name}
									</p>
									<p className="truncate text-[12px] text-text-sub-600">
										{org.slug}
									</p>
								</div>
								<StatusPill status={org.status} />
							</button>
						))
					) : isPending ? (
						<div className="space-y-2 px-3 py-3">
							<Skeleton className="h-4 w-40" />
							<Skeleton className="h-3 w-24" />
						</div>
					) : (
						<p className="px-3 py-3 text-[12px] text-text-sub-600">
							No organizations match.
						</p>
					)}
				</div>
			) : null}
		</div>
	);
}
