"use client";

import { ActionKbd } from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import * as Tooltip from "@reloop/ui/tooltip";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import {
	type ReactElement,
	type ReactNode,
	useCallback,
	useEffect,
	useId,
	useRef,
	useState,
} from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { dataTableToolbarControlClassName } from "./toolbar-control";
import { useToolbarRefresh } from "./use-toolbar-refresh";

const SEARCH_DEBOUNCE_MS = 250;

/** Row above a `DataTable`: filters on the left, view controls on the right. */
export function Toolbar({
	children,
	actions,
	className,
}: {
	/** Search + filter chips. */
	children: ReactNode;
	/** Right-aligned controls (refresh, view options). */
	actions?: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<div
			role="toolbar"
			aria-orientation="horizontal"
			className={cn(
				"flex w-full items-start justify-between gap-2 max-sm:flex-wrap max-sm:items-center",
				className,
			)}
		>
			<div className="flex min-w-0 flex-1 flex-wrap items-center gap-2 max-sm:contents">
				{children}
			</div>
			{actions ? (
				<div className="flex shrink-0 items-center gap-2 max-sm:ml-auto">
					{actions}
				</div>
			) : null}
		</div>
	);
}

/**
 * Search box bound to a nuqs param (default `?q=`). Typing is debounced into
 * the URL and resets `?page=`; Enter commits at once. "/" focuses it.
 */
export function ToolbarSearch({
	placeholder = "Search…",
	param = "q",
	pageParam = "page",
	ariaLabel,
	className,
}: {
	placeholder?: string;
	param?: string;
	pageParam?: string;
	ariaLabel?: string;
	className?: string;
}): ReactElement {
	const [value, setValue] = useQueryState(param, parseAsString.withDefault(""));
	const [, setPage] = useQueryState(pageParam, parseAsInteger.withDefault(1));
	const [draft, setDraft] = useState(value);
	const inputRef = useRef<HTMLInputElement>(null);
	const inputId = useId();
	const timerRef = useRef<ReturnType<typeof setTimeout> | null>(null);

	// External URL changes (back/forward, clear filters) win over the draft.
	useEffect(() => {
		setDraft(value);
	}, [value]);

	const commit = useCallback(
		(next: string) => {
			if (timerRef.current) {
				clearTimeout(timerRef.current);
				timerRef.current = null;
			}
			const trimmed = next.trim();
			if (trimmed === value) return;
			void setValue(trimmed || null);
			void setPage(null);
		},
		[setPage, setValue, value],
	);

	useEffect(
		() => () => {
			if (timerRef.current) clearTimeout(timerRef.current);
		},
		[],
	);

	const focusSearch = useCallback(() => {
		const input = inputRef.current ?? document.getElementById(inputId);
		if (!(input instanceof HTMLInputElement)) return;
		input.focus();
		input.select();
	}, [inputId]);

	// "slash" matches e.code (Slash); "/" alone never fires under react-hotkeys-hook.
	useHotkeys(
		"slash",
		(e) => {
			e.preventDefault();
			focusSearch();
		},
		{ enableOnFormTags: false, preventDefault: true },
	);

	return (
		<Input.Root
			size="small"
			className={cn(
				"w-full rounded-xl shadow-none! sm:w-48 lg:w-64",
				className,
			)}
		>
			<Input.Wrapper>
				<Input.Icon as={Icon} name="search" size="small" />
				<Input.Input
					id={inputId}
					ref={inputRef}
					placeholder={placeholder}
					value={draft}
					aria-keyshortcuts="/"
					aria-label={ariaLabel ?? placeholder}
					onChange={(e) => {
						const next = e.target.value;
						setDraft(next);
						if (timerRef.current) clearTimeout(timerRef.current);
						timerRef.current = setTimeout(
							() => commit(next),
							SEARCH_DEBOUNCE_MS,
						);
					}}
					onKeyDown={(e) => {
						if (e.key === "Enter") {
							e.preventDefault();
							commit(draft);
						} else if (e.key === "Escape" && draft) {
							e.preventDefault();
							setDraft("");
							commit("");
						}
					}}
				/>
				{draft ? (
					<button
						type="button"
						aria-label="Clear search"
						onClick={() => {
							setDraft("");
							commit("");
							focusSearch();
						}}
						className="shrink-0 text-text-soft-400 transition-colors hover:text-text-strong-950"
					>
						<Icon name="cross" className="size-3.5" />
					</button>
				) : (
					<button
						type="button"
						tabIndex={-1}
						aria-label="Focus search"
						onMouseDown={(e) => {
							e.preventDefault();
							focusSearch();
						}}
						className="shrink-0 cursor-pointer rounded-[5px] outline-none focus-visible:ring-2 focus-visible:ring-stroke-strong-950"
					>
						<ActionKbd>/</ActionKbd>
					</button>
				)}
			</Input.Wrapper>
		</Input.Root>
	);
}

/** Refresh control with the dashboard spin + tooltip. "R" triggers it. */
export function RefreshButton({
	onRefresh,
	label = "Refresh",
	description = "Reload from the server.",
}: {
	onRefresh: () => unknown;
	label?: string;
	description?: string;
}): ReactElement {
	const { isRefreshing, refresh } = useToolbarRefresh(onRefresh);

	useHotkeys(
		"r",
		(e) => {
			e.preventDefault();
			refresh();
		},
		{ enableOnFormTags: false, preventDefault: true },
	);

	return (
		<Tooltip.Root delayDuration={200}>
			<Tooltip.Trigger asChild>
				<button
					type="button"
					onClick={refresh}
					disabled={isRefreshing}
					className={cn(
						dataTableToolbarControlClassName,
						"gap-2 px-1.5",
						isRefreshing ? "pointer-events-none" : "cursor-pointer",
					)}
					aria-label={label}
					aria-keyshortcuts="r"
					aria-busy={isRefreshing}
				>
					<Icon
						name="rotate-cw"
						className={cn(
							"h-3.5 w-3.5 shrink-0",
							isRefreshing && "animate-spin",
						)}
					/>
					<ActionKbd>R</ActionKbd>
				</button>
			</Tooltip.Trigger>
			<Tooltip.Content
				side="top"
				sideOffset={-1}
				size="medium"
				variant="light"
				className="max-w-63 p-2.5"
			>
				<div className="flex items-start gap-2.5">
					<div
						className="mt-0.5 flex size-7 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 ring-1 ring-stroke-soft-200"
						aria-hidden
					>
						<Icon
							name="rotate-cw"
							className={cn(
								"h-3.5 w-3.5 text-text-sub-600",
								isRefreshing && "animate-spin",
							)}
						/>
					</div>
					<div className="min-w-0 flex-1">
						<div className="flex items-center justify-between gap-3">
							<p className="font-medium text-label-sm text-text-strong-950">
								{isRefreshing ? "Refreshing…" : label}
							</p>
							<ActionKbd>R</ActionKbd>
						</div>
						<p className="mt-0.5 text-paragraph-xs text-text-sub-600">
							{description}
						</p>
					</div>
				</div>
			</Tooltip.Content>
		</Tooltip.Root>
	);
}
