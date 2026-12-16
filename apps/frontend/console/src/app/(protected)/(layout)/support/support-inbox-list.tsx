"use client";

import { ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { ToolbarSearch } from "@fe/console/components/kit/toolbar";
import { useRestrictedOrgs } from "@fe/console/lib/abuse";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { SupportConversation } from "@fe/console/lib/support-types";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import { Skeleton } from "@reloop/ui/skeleton";
import type { ReactElement } from "react";
import { SupportPersonAvatar } from "./support-avatar";

export const SUPPORT_FILTERS = ["open", "closed", "all"] as const;
export type SupportFilter = (typeof SUPPORT_FILTERS)[number];

const FILTER_LABEL: Record<SupportFilter, string> = {
	open: "Open",
	closed: "Closed",
	all: "All",
};

/** Left column: search, Open/Closed/All, and the conversation rows. */
export function SupportInboxList({
	filter,
	onFilterChange,
	search,
	onClearSearch,
	conversations,
	isLoading,
	error,
	onRetry,
	activeId,
	onSelect,
	className,
}: {
	filter: SupportFilter;
	onFilterChange: (next: SupportFilter) => void;
	search: string;
	onClearSearch: () => void;
	conversations: SupportConversation[];
	isLoading: boolean;
	error?: unknown;
	onRetry: () => void;
	activeId: string | null;
	onSelect: (id: string) => void;
	className?: string;
}): ReactElement {
	// Conversations don't carry the org's restriction; match against the
	// restricted list (one shared request).
	const { restricted } = useRestrictedOrgs();
	return (
		<aside
			className={cn(
				"w-full flex-col border-stroke-soft-100 bg-bg-weak-50/50 md:w-[300px] md:shrink-0 md:border-r lg:w-[320px] dark:border-stroke-soft-100/40 dark:bg-black",
				className,
			)}
		>
			<div className="space-y-2 border-stroke-soft-100 border-b px-3 py-3 dark:border-stroke-soft-100/40">
				<ToolbarSearch
					placeholder="Search name, email, message…"
					ariaLabel="Search conversations"
					className="w-full sm:w-full lg:w-full"
				/>
				<SegmentedControl.Root
					value={filter}
					onValueChange={(v) => {
						const next = SUPPORT_FILTERS.find((f) => f === v);
						if (next) onFilterChange(next);
					}}
				>
					<SegmentedControl.List
						aria-label="Conversation status"
						className="h-9 rounded-xl dark:bg-white/[0.06]"
					>
						{SUPPORT_FILTERS.map((f) => (
							<SegmentedControl.Trigger
								key={f}
								value={f}
								className="cursor-pointer px-2.5 text-xs"
							>
								{FILTER_LABEL[f]}
							</SegmentedControl.Trigger>
						))}
					</SegmentedControl.List>
				</SegmentedControl.Root>
			</div>

			<div className="flex-1 overflow-y-auto">
				{isLoading ? (
					<div
						aria-busy
						className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40"
					>
						{Array.from({ length: 6 }).map((_, i) => (
							<div
								key={`conv-skeleton-${i}`}
								className="flex gap-2.5 px-3 py-3"
							>
								<Skeleton className="size-8 shrink-0 rounded-full" />
								<div className="min-w-0 flex-1 space-y-1.5">
									<Skeleton className="h-3.5 w-28" />
									<Skeleton className="h-3 w-36" />
									<Skeleton className="h-3 w-full" />
								</div>
							</div>
						))}
					</div>
				) : error && conversations.length === 0 ? (
					<ErrorState
						title="Couldn't load conversations"
						description={
							error instanceof Error ? error.message : "Try again in a moment."
						}
						onRetry={onRetry}
					/>
				) : conversations.length === 0 ? (
					<div className="flex flex-col items-center px-4 py-10 text-center">
						<Icon
							name={search ? "search" : "inbox"}
							className="mb-3 h-7 w-7 text-text-sub-600"
						/>
						<p className="font-medium text-[13px] text-text-strong-950">
							{search ? "No matches" : "Inbox clear"}
						</p>
						<p className="mt-1 text-[12px] text-text-sub-600">
							{search
								? "Try another search"
								: filter === "open"
									? "No open conversations"
									: "Nothing here"}
						</p>
						{search ? (
							<Button.Root
								variant="neutral"
								mode="stroke"
								size="xsmall"
								onClick={onClearSearch}
								className="mt-3 gap-1.5 rounded-lg"
							>
								<Icon
									name="cross-circle"
									className="h-3.5 w-3.5 text-text-sub-600"
								/>
								Clear search
							</Button.Root>
						) : null}
					</div>
				) : (
					conversations.map((c) => (
						<ConversationRow
							key={c.id}
							conversation={c}
							active={c.id === activeId}
							restricted={
								c.organizationId ? restricted.has(c.organizationId) : false
							}
							onSelect={onSelect}
						/>
					))
				)}
			</div>
		</aside>
	);
}

function ConversationRow({
	conversation: c,
	active,
	restricted,
	onSelect,
}: {
	conversation: SupportConversation;
	active: boolean;
	restricted: boolean;
	onSelect: (id: string) => void;
}): ReactElement {
	const unread = c.unreadCount ?? 0;
	const waiting = unread > 0 && c.status === "open";
	return (
		<button
			type="button"
			onClick={() => onSelect(c.id)}
			aria-current={active ? "true" : undefined}
			className={cn(
				"relative w-full border-stroke-soft-100 border-b px-3 py-3 text-left transition-colors dark:border-stroke-soft-100/40",
				"before:absolute before:inset-y-2 before:left-0 before:w-0.5 before:rounded-full before:bg-text-strong-950 before:opacity-0 before:transition-opacity",
				active
					? "bg-bg-white-0 before:opacity-100 dark:bg-white/[0.06]"
					: "hover:bg-bg-white-0/80 dark:hover:bg-white/[0.03]",
				waiting && !active && "bg-warning-lighter/60",
			)}
		>
			<div className="flex gap-2.5">
				<div className="relative shrink-0">
					<SupportPersonAvatar
						name={c.userName}
						email={c.userEmail}
						image={c.userImage}
						size="32"
					/>
					{waiting ? (
						<span className="-right-0.5 -bottom-0.5 absolute h-2.5 w-2.5 rounded-full bg-warning-base ring-2 ring-bg-weak-50 dark:ring-black" />
					) : null}
				</div>
				<div className="min-w-0 flex-1">
					<div className="flex items-start justify-between gap-2">
						<p
							className={cn(
								"truncate text-[13px] text-text-strong-950",
								waiting ? "font-semibold" : "font-medium",
							)}
						>
							{c.userName || c.userEmail || "Customer"}
						</p>
						<span className="shrink-0 text-[10px] text-text-soft-400 tabular-nums">
							{formatRelativeTime(c.lastMessageAt)}
						</span>
					</div>
					<p className="truncate text-[11px] text-text-sub-600">
						{c.userEmail}
					</p>
					<p
						className={cn(
							"mt-1 line-clamp-2 text-[12px] leading-snug",
							waiting
								? "font-medium text-text-strong-950"
								: "text-text-sub-600",
						)}
					>
						{c.lastMessagePreview || "No messages yet"}
					</p>
					<div className="mt-1.5 flex flex-wrap items-center gap-1.5">
						<StatusPill status={c.status} />
						{restricted ? (
							<StatusPill
								status="Restricted"
								tone="red"
								className="px-1.5 py-0 text-[10px]"
							/>
						) : null}
						{waiting ? (
							<span className="rounded-full bg-warning-base px-1.5 py-0.5 font-semibold text-[9px] text-static-white uppercase tracking-wide">
								Needs reply
							</span>
						) : null}
						{unread > 0 ? (
							<span className="rounded-full bg-bg-white-0 px-1.5 py-0.5 font-semibold text-[10px] text-text-sub-600 tabular-nums ring-1 ring-stroke-soft-100 dark:bg-transparent dark:ring-stroke-soft-100/40">
								{unread > 99 ? "99+" : unread}
							</span>
						) : null}
					</div>
				</div>
			</div>
		</button>
	);
}
