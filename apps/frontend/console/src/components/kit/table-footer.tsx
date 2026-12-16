"use client";

import { AnimatedHoverBackground } from "@fe/console/components/shell/animated-hover-background";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import * as Dropdown from "@reloop/ui/dropdown";
import { Icon } from "@reloop/ui/icon";
import { parseAsInteger, useQueryState } from "nuqs";
import { type ReactElement, useRef, useState } from "react";

const DEFAULT_PAGE_SIZES = [10, 20, 50, 100];

/** Compact page-size picker with the sliding hover pill (dashboard api-keys table). */
export function PageSizeDropdown({
	value,
	onValueChange,
	options = DEFAULT_PAGE_SIZES,
}: {
	value: number;
	onValueChange: (value: number) => void;
	options?: number[];
}): ReactElement {
	const [hoverIdx, setHoverIdx] = useState<number | undefined>(undefined);
	const [dropdownOpen, setDropdownOpen] = useState(false);
	const itemRefs = useRef<HTMLDivElement[]>([]);

	const selectedIdx = options.indexOf(value);
	const activeIdx = hoverIdx !== undefined ? hoverIdx : selectedIdx;
	const currentTab = itemRefs.current[activeIdx];
	const currentRect = currentTab?.getBoundingClientRect();

	return (
		<Dropdown.Root
			open={dropdownOpen}
			onOpenChange={(next) => {
				setDropdownOpen(next);
				if (!next) setHoverIdx(undefined);
			}}
		>
			<Dropdown.Trigger asChild>
				<button
					type="button"
					aria-label="Rows per page"
					className={cn(
						"flex items-center gap-1 rounded-md px-1.5 py-0.5 text-label-xs text-text-sub-600 uppercase outline-none transition-colors focus-visible:ring-2 focus-visible:ring-stroke-strong-950",
						hoverIdx !== undefined || dropdownOpen
							? "bg-bg-weak-50 text-text-strong-950"
							: "hover:bg-bg-weak-50 hover:text-text-strong-950",
					)}
				>
					{value}
					<Icon
						name="chevron-down"
						className={cn(
							"h-3 w-3 transition-transform duration-200",
							dropdownOpen && "rotate-180",
						)}
					/>
				</button>
			</Dropdown.Trigger>
			<Dropdown.Content align="start" className="w-20 rounded-xl p-1.5">
				<div className="relative">
					{options.map((size, idx) => (
						<Dropdown.Item
							key={size}
							ref={(el) => {
								if (el) itemRefs.current[idx] = el;
							}}
							onFocus={() => setHoverIdx(idx)}
							onPointerEnter={() => setHoverIdx(idx)}
							onPointerLeave={() => setHoverIdx(undefined)}
							onSelect={() => {
								setHoverIdx(undefined);
								onValueChange(size);
							}}
							className="relative z-10 w-full justify-between gap-2 rounded-lg px-2 py-1.5 font-normal text-text-strong-950 text-xs data-[highlighted]:bg-transparent"
						>
							{size}
							{value === size && (
								<Icon name="check-circle" className="h-3 w-3" />
							)}
						</Dropdown.Item>
					))}
					<AnimatedHoverBackground rect={currentRect} tabElement={currentTab} />
				</div>
			</Dropdown.Content>
		</Dropdown.Root>
	);
}

export function PaginationControls({
	currentPage,
	totalPages,
	onPageChange,
	isLoading = false,
}: {
	currentPage: number;
	totalPages: number;
	onPageChange: (page: number) => void;
	isLoading?: boolean;
}): ReactElement {
	const showButtons = totalPages > 1;

	return (
		<div className="flex items-center gap-1">
			{showButtons && (
				<Button.Root
					variant="neutral"
					mode="stroke"
					size="xxsmall"
					aria-label="Previous page"
					onClick={() => onPageChange(Math.max(1, currentPage - 1))}
					disabled={currentPage <= 1 || isLoading}
					className="h-5 w-5 rounded-md! p-1"
				>
					<Icon name="chevron-left" className="h-3.5 w-3.5" />
				</Button.Root>
			)}
			<span className="px-2 text-text-sub-600 text-xs tabular-nums">
				Page {currentPage} of {Math.max(1, totalPages)}
			</span>
			{showButtons && (
				<Button.Root
					variant="neutral"
					mode="stroke"
					size="xxsmall"
					aria-label="Next page"
					onClick={() => onPageChange(Math.min(totalPages, currentPage + 1))}
					disabled={currentPage >= totalPages || isLoading}
					className="h-5 w-5 rounded-md! p-1"
				>
					<Icon name="chevron-right" className="h-3.5 w-3.5" />
				</Button.Root>
			)}
		</div>
	);
}

/**
 * Footer row for `DataTable`: range summary + page size on the left,
 * pager on the right. Bound to `?page=` / `?limit=` via nuqs; `defaultLimit`
 * must match the default the page uses to read `limit`.
 */
export function TableFooter({
	total,
	isLoading,
	itemName = "rows",
	defaultLimit = 10,
	pageSizeOptions = DEFAULT_PAGE_SIZES,
	className,
}: {
	total: number;
	isLoading?: boolean;
	itemName?: string;
	defaultLimit?: number;
	pageSizeOptions?: number[];
	className?: string;
}): ReactElement | null {
	const [currentPage, setCurrentPage] = useQueryState(
		"page",
		parseAsInteger.withDefault(1),
	);
	const [pageSize, setPageSize] = useQueryState(
		"limit",
		parseAsInteger.withDefault(defaultLimit),
	);

	const limit = pageSize > 0 ? pageSize : defaultLimit;
	const totalPages = Math.max(1, Math.ceil(total / limit));
	const page = Math.min(Math.max(1, currentPage), totalPages);

	if (total <= 0) return null;

	const start = (page - 1) * limit + 1;
	const end = Math.min(page * limit, total);
	const options = pageSizeOptions.includes(limit)
		? pageSizeOptions
		: [...pageSizeOptions, limit].sort((a, b) => a - b);

	return (
		<div
			className={cn(
				"flex items-center justify-between gap-3 px-4 py-2 text-label-xs text-text-sub-600",
				className,
			)}
		>
			<div className="flex min-w-0 items-center gap-3">
				<span className="hidden truncate tabular-nums sm:inline">
					{start.toLocaleString()}–{end.toLocaleString()} of{" "}
					{total.toLocaleString()} {itemName}
				</span>
				<PageSizeDropdown
					value={limit}
					options={options}
					onValueChange={(value) => {
						void setPageSize(value);
						void setCurrentPage(1);
					}}
				/>
			</div>
			<PaginationControls
				currentPage={page}
				totalPages={totalPages}
				onPageChange={(p) => void setCurrentPage(p)}
				isLoading={isLoading}
			/>
		</div>
	);
}
