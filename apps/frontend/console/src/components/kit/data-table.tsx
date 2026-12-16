"use client";

import { cn } from "@reloop/ui/cn";
import { Skeleton } from "@reloop/ui/skeleton";
import {
	type ColumnDef,
	flexRender,
	getCoreRowModel,
	type RowData,
	useReactTable,
} from "@tanstack/react-table";
import { useRouter } from "next/navigation";
import type { CSSProperties, MouseEvent, ReactElement, ReactNode } from "react";

declare module "@tanstack/react-table" {
	// Merged into TanStack's ColumnMeta; the generics must match its declaration.
	// biome-ignore lint/correctness/noUnusedVariables: declaration merging requires the same type params
	interface ColumnMeta<TData extends RowData, TValue> {
		/** CSS grid track, e.g. "minmax(220px,1fr)" or "120px". Default "minmax(0,1fr)". */
		width?: string;
		/** Skeleton bar classes for the loading row, e.g. "h-4 w-24". */
		skeleton?: string;
		/** Extra classes on header + body cells. */
		className?: string;
	}
}

/** Elements inside a row that handle their own clicks (row navigation skips them). */
const INTERACTIVE_SELECTOR =
	'a,button,input,select,textarea,label,[role="menuitem"],[role="checkbox"],[data-row-click-ignore]';

export type DataTableProps<TData> = {
	data: TData[];
	columns: ColumnDef<TData, unknown>[];
	getRowId: (row: TData) => string;
	/** True while fetching; skeleton rows show only when there is no data yet. */
	isLoading?: boolean;
	loadingRows?: number;
	/** Rendered in place of rows when `data` is empty and not loading. */
	empty?: ReactNode;
	/** Clicking a row (outside links/buttons) navigates here. */
	getRowHref?: (row: TData) => string | undefined;
	/** Clicking a row (outside links/buttons) calls this, e.g. to open a drawer. Ignored when the row has an href. */
	onRowSelect?: (row: TData) => void;
	/** Trailing actions cell (e.g. an `OverflowActionsMenu`), outside the column model. */
	renderRowActions?: (row: TData) => ReactNode;
	/** Grid track for the actions cell. */
	actionsWidth?: string;
	/** Highlight a row (e.g. while its menu or drawer is open). */
	isRowActive?: (row: TData) => boolean;
	/** Usually a `TableFooter`. */
	footer?: ReactNode;
	/** Below this width the table scrolls sideways instead of squashing. */
	minWidth?: number;
	className?: string;
};

function gridStyle<TData>(
	columns: ColumnDef<TData, unknown>[],
	hasActions: boolean,
	actionsWidth: string,
): CSSProperties {
	const tracks = columns.map((c) => c.meta?.width ?? "minmax(0,1fr)");
	if (hasActions) tracks.push(actionsWidth);
	return { gridTemplateColumns: tracks.join(" ") };
}

/**
 * TanStack table rendered as the dashboard's CSS-grid list: a soft header
 * strip with the rows card overlapping it, divided rows with hover, and the
 * footer inside the card (outside the sideways scroller on small screens).
 */
export function DataTable<TData>({
	data,
	columns,
	getRowId,
	isLoading = false,
	loadingRows = 5,
	empty,
	getRowHref,
	onRowSelect,
	renderRowActions,
	actionsWidth = "40px",
	isRowActive,
	footer,
	minWidth = 900,
	className,
}: DataTableProps<TData>): ReactElement {
	const router = useRouter();
	const table = useReactTable({
		data,
		columns,
		getCoreRowModel: getCoreRowModel(),
		getRowId: (row) => getRowId(row),
		manualPagination: true,
		manualFiltering: true,
		manualSorting: true,
	});

	const hasActions = Boolean(renderRowActions);
	const style = gridStyle(columns, hasActions, actionsWidth);
	const headerGroup = table.getHeaderGroups()[0];
	const rows = table.getRowModel().rows;
	const showSkeleton = isLoading && data.length === 0;

	const onRowClick = (e: MouseEvent<HTMLDivElement>, href?: string): void => {
		if (!href) return;
		const target = e.target as HTMLElement;
		if (target.closest(INTERACTIVE_SELECTOR)) return;
		// Respect text selection: dragging to copy an ID shouldn't navigate.
		if (window.getSelection()?.toString()) return;
		if (e.metaKey || e.ctrlKey) {
			window.open(`/console${href}`, "_blank", "noopener");
			return;
		}
		router.push(href);
	};

	return (
		<div
			className={cn(
				"w-full text-paragraph-sm max-md:overflow-hidden max-md:rounded-[14px] max-md:border max-md:border-stroke-soft-100 dark:max-md:border-stroke-soft-100/70",
				className,
			)}
		>
			<div className="w-full overflow-x-auto">
				<div style={{ minWidth }}>
					<div
						style={style}
						className="grid items-center gap-x-3 rounded-t-[14px] border-stroke-soft-100 border-t border-r border-l bg-bg-weak-50/50 px-4 pt-2.5 pb-5 font-medium text-text-sub-600 text-xs max-md:rounded-none max-md:border-0 max-md:pb-2.5 dark:border-[#101010] dark:bg-bg-weak-50/40"
					>
						{headerGroup?.headers.map((header) => (
							<div
								key={header.id}
								className={cn(
									"flex min-w-0 items-center gap-1",
									header.column.columnDef.meta?.className,
								)}
							>
								{header.isPlaceholder
									? null
									: flexRender(
											header.column.columnDef.header,
											header.getContext(),
										)}
							</div>
						))}
						{hasActions ? <div aria-hidden /> : null}
					</div>

					<div className="-mt-2.5 divide-y divide-stroke-soft-100 overflow-visible rounded-xl border border-stroke-soft-100 bg-bg-white-0 max-md:mt-0 max-md:rounded-none max-md:border-0 max-md:border-t dark:divide-stroke-soft-100 dark:border-stroke-soft-100/70 dark:bg-black [&>*:first-child]:rounded-t-[11px] max-md:[&>*:first-child]:rounded-none">
						{showSkeleton ? (
							Array.from({ length: loadingRows }).map((_, index) => (
								<div
									key={`skeleton-${index}`}
									style={style}
									className="grid items-center gap-x-3 px-4 py-3"
								>
									{columns.map((column, ci) => (
										<Skeleton
											key={`skeleton-${index}-${column.id ?? ci}`}
											className={column.meta?.skeleton ?? "h-4 w-20"}
										/>
									))}
									{hasActions ? (
										<Skeleton className="h-7 w-7 rounded-lg" />
									) : null}
								</div>
							))
						) : rows.length === 0 ? (
							// Pinned to the visible part of the sideways scroller so the
							// empty / error state stays on screen at phone width (the
							// grid itself is `minWidth` wide).
							<div className="sticky left-0 w-[min(100%,calc(100vw-2rem))]">
								{empty}
							</div>
						) : (
							rows.map((row) => {
								const href = getRowHref?.(row.original);
								const select =
									!href && onRowSelect
										? (e: MouseEvent<HTMLDivElement>): void => {
												const target = e.target as HTMLElement;
												if (target.closest(INTERACTIVE_SELECTOR)) return;
												if (window.getSelection()?.toString()) return;
												onRowSelect(row.original);
											}
										: undefined;
								const active = isRowActive?.(row.original) ?? false;
								return (
									<div
										key={row.id}
										style={style}
										onClick={href ? (e) => onRowClick(e, href) : select}
										className={cn(
											"group/row grid w-full items-center gap-x-3 px-4 py-2.5 text-left",
											"hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]",
											(href || select) && "cursor-pointer",
											active && "bg-bg-weak-50/50 dark:bg-white/[0.06]",
										)}
									>
										{row.getVisibleCells().map((cell) => (
											<div
												key={cell.id}
												className={cn(
													"min-w-0",
													cell.column.columnDef.meta?.className,
												)}
											>
												{flexRender(
													cell.column.columnDef.cell,
													cell.getContext(),
												)}
											</div>
										))}
										{hasActions ? (
											<div data-row-click-ignore className="flex justify-end">
												{renderRowActions?.(row.original)}
											</div>
										) : null}
									</div>
								);
							})
						)}

						{footer ? <div className="max-md:hidden">{footer}</div> : null}
					</div>
				</div>
			</div>
			{footer ? (
				<div className="bg-bg-white-0 md:hidden dark:bg-black">{footer}</div>
			) : null}
		</div>
	);
}
