"use client";

import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
} from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import * as Tooltip from "@reloop/ui/tooltip";
import type { KeyboardEvent, ReactElement, ReactNode } from "react";
import { bounceTone, formatPercent, planLabel } from "./format";
import { OrgEmailsPanel } from "./org-emails-panel";
import type { OrgSendingRow, OrgSort, SortOrder } from "./types";

const GRID =
	"28px minmax(220px,1.8fr) minmax(150px,1.1fr) 92px 128px 76px 104px";
const MIN_WIDTH = 860;

type Column = {
	id: string;
	label: string;
	sort?: OrgSort;
	align?: "right";
	/** What the column means, for the header tooltip. */
	hint?: string;
};

const COLUMNS: Column[] = [
	{ id: "expand", label: "" },
	{ id: "org", label: "Organization" },
	{ id: "sent", label: "Sent", sort: "sent" },
	{
		id: "delivered",
		label: "Delivered",
		sort: "delivered",
		align: "right",
		hint: "Share of sent emails accepted by the receiving mail server",
	},
	{
		id: "bounced",
		label: "Bounced",
		sort: "bounced",
		align: "right",
		hint: "Rejected by the receiving server. Above 5% hurts everyone's delivery.",
	},
	{
		id: "failed",
		label: "Failed",
		sort: "failed",
		align: "right",
		hint: "Could not be sent at all",
	},
	{ id: "last", label: "Last sent", sort: "lastSentAt", align: "right" },
];

function SortHeader({
	column,
	sort,
	order,
	onSort,
}: {
	column: Column;
	sort: OrgSort;
	order: SortOrder;
	onSort: (sort: OrgSort) => void;
}): ReactElement {
	if (!column.sort) {
		return <span className="truncate">{column.label}</span>;
	}
	const active = sort === column.sort;
	const key = column.sort;
	const directionLabel = order === "desc" ? "highest first" : "lowest first";
	return (
		<button
			type="button"
			onClick={() => onSort(key)}
			title={column.hint}
			aria-label={
				active
					? `${column.label}, sorted ${directionLabel}. Click to reverse.`
					: `Sort by ${column.label.toLowerCase()}`
			}
			className={cn(
				"-mx-1 inline-flex items-center gap-1 rounded-md px-1 py-0.5 transition-colors hover:text-text-strong-950",
				column.align === "right" && "ml-auto",
				active && "text-text-strong-950",
			)}
		>
			{column.label}
			<Icon
				name={active && order === "asc" ? "chevron-up" : "chevron-down"}
				className={cn(
					"h-3 w-3 shrink-0 transition-opacity",
					active ? "opacity-100" : "opacity-0 group-hover/header:opacity-40",
				)}
			/>
		</button>
	);
}

function Marker({
	tone,
	children,
	tip,
}: {
	tone: "red" | "amber" | "gray";
	children: ReactNode;
	tip?: string;
}): ReactElement {
	const pill = (
		<span
			className={cn(
				"inline-flex shrink-0 items-center gap-1 rounded-full px-1.5 py-px font-medium text-[10.5px] ring-1 ring-inset",
				tone === "red" && "bg-error-base/10 text-error-base ring-error-base/20",
				tone === "amber" &&
					"bg-warning-base/10 text-warning-base ring-warning-base/20",
				tone === "gray" &&
					"bg-bg-weak-50 text-text-sub-600 ring-stroke-soft-200 dark:bg-white/[0.06] dark:ring-stroke-soft-100/40",
			)}
		>
			{children}
		</span>
	);
	if (!tip) return pill;
	return (
		<Tooltip.Root delayDuration={200}>
			<Tooltip.Trigger asChild>{pill}</Tooltip.Trigger>
			<Tooltip.Content side="top" size="small" className="max-w-60">
				{tip}
			</Tooltip.Content>
		</Tooltip.Root>
	);
}

/**
 * Restricting an organization also suspends it, so a restricted org shows
 * only "Restricted"; the status pill is for other suspensions.
 */
function isSuspended(row: OrgSendingRow): boolean {
	return row.status !== "active" && !row.restricted;
}

function capitalize(value: string): string {
	return value.charAt(0).toUpperCase() + value.slice(1);
}

/**
 * The row's name for assistive tech: everything a sighted reader gets from
 * the cells and pills, flags included (the tooltips are mouse-only).
 */
function rowLabel(row: OrgSendingRow, expanded: boolean): string {
	const flags: string[] = [];
	if (isSuspended(row)) flags.push(capitalize(row.status));
	if (row.restricted) flags.push("Restricted, sending paused");
	if (row.isSuspect) flags.push("Suspect");
	if (row.openAbuseEvents > 0) {
		flags.push(
			row.openAbuseEvents === 1
				? "1 open abuse report"
				: `${formatNumber(row.openAbuseEvents)} open abuse reports`,
		);
	}
	const parts = [
		`${row.name || row.slug}, ${planLabel(row.plan)} plan`,
		...flags,
		`${formatNumber(row.sent)} sent`,
		`${formatPercent(row.deliveryRate)} delivered`,
		`${formatNumber(row.bounced)} bounced (${formatPercent(row.bounceRate)})`,
		`${formatNumber(row.failed)} failed`,
		`last sent ${formatRelativeTime(row.lastSentAt)}`,
	];
	return `${parts.join(". ")}. ${expanded ? "Hide" : "Show"} emails`;
}

function OrgCell({ row }: { row: OrgSendingRow }): ReactElement {
	const suspended = isSuspended(row);
	return (
		<div className="flex min-w-0 items-center gap-1.5">
			<span
				className="truncate font-medium text-[13px] text-text-strong-950"
				title={`${row.name} (${row.slug})`}
			>
				{row.name || row.slug}
			</span>
			<Marker tone="gray">{planLabel(row.plan)}</Marker>
			{suspended ? (
				<Marker tone="red" tip={`This organization is ${row.status}.`}>
					{capitalize(row.status)}
				</Marker>
			) : null}
			{row.restricted ? (
				<Marker
					tone="red"
					tip="Suspended and sending is paused while this account is reviewed for phishing or scams."
				>
					Restricted
				</Marker>
			) : null}
			{row.isSuspect ? (
				<Marker tone="amber" tip="Flagged as a possible spam or scam sender.">
					Suspect
				</Marker>
			) : null}
			{row.openAbuseEvents > 0 ? (
				<Tooltip.Root delayDuration={200}>
					<Tooltip.Trigger asChild>
						<span className="inline-flex shrink-0 items-center gap-1 font-medium text-[11px] text-error-base tabular-nums">
							<span className="h-1.5 w-1.5 rounded-full bg-error-base" />
							{formatNumber(row.openAbuseEvents)}
						</span>
					</Tooltip.Trigger>
					<Tooltip.Content side="top" size="small" className="max-w-60">
						{row.openAbuseEvents === 1
							? "1 abuse report waiting for review"
							: `${formatNumber(row.openAbuseEvents)} abuse reports waiting for review`}
					</Tooltip.Content>
				</Tooltip.Root>
			) : null}
		</div>
	);
}

function SentCell({
	sent,
	maxSent,
}: {
	sent: number;
	maxSent: number;
}): ReactElement {
	const width =
		maxSent > 0 ? Math.max(2, Math.round((sent / maxSent) * 100)) : 0;
	return (
		<div className="flex min-w-0 items-center gap-2.5">
			<span className="w-[64px] shrink-0 font-semibold text-[13px] text-text-strong-950 tabular-nums">
				{formatNumber(sent)}
			</span>
			<div
				className="h-1.5 min-w-0 flex-1 overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.06]"
				aria-hidden
			>
				<div
					className="h-full rounded-full bg-text-strong-950/70 dark:bg-white/60"
					style={{ width: `${width}%` }}
				/>
			</div>
		</div>
	);
}

function BouncedCell({ row }: { row: OrgSendingRow }): ReactElement {
	const tone = bounceTone(row.bounceRate);
	return (
		<span
			className={cn(
				"block text-right text-[13px] tabular-nums",
				tone === "bad" && "font-medium text-error-base",
				tone === "warn" && "font-medium text-warning-base",
				tone === "ok" && "text-text-sub-600",
			)}
		>
			{formatNumber(row.bounced)}
			<span className="text-text-soft-400"> · </span>
			{formatPercent(row.bounceRate)}
		</span>
	);
}

function OrgRow({
	row,
	maxSent,
	expanded,
	onToggle,
	since,
	refreshInterval,
}: {
	row: OrgSendingRow;
	maxSent: number;
	expanded: boolean;
	onToggle: (orgId: string) => void;
	since: string;
	refreshInterval: number;
}): ReactElement {
	const flagged = row.restricted || row.openAbuseEvents > 0;
	const panelId = `org-panel-${row.organizationId}`;

	const onKeyDown = (e: KeyboardEvent<HTMLDivElement>): void => {
		if (e.target !== e.currentTarget) return;
		if (e.key === "Enter" || e.key === " ") {
			e.preventDefault();
			onToggle(row.organizationId);
		}
	};

	return (
		<div className="relative">
			{flagged ? (
				<span
					aria-hidden
					className="pointer-events-none absolute inset-y-0 left-0 z-10 w-[3px] bg-error-base/70"
				/>
			) : null}
			{/* biome-ignore lint/a11y/useSemanticElements: a grid row that toggles; a <button> cannot hold the tooltip triggers */}
			<div
				role="button"
				tabIndex={0}
				aria-expanded={expanded}
				aria-controls={panelId}
				aria-label={rowLabel(row, expanded)}
				onClick={(e) => {
					if (window.getSelection()?.toString()) return;
					if ((e.target as HTMLElement).closest("a")) return;
					onToggle(row.organizationId);
				}}
				onKeyDown={onKeyDown}
				style={{ gridTemplateColumns: GRID }}
				className={cn(
					"grid cursor-pointer items-center gap-x-3 px-4 py-2.5 outline-none transition-colors",
					"hover:bg-bg-weak-50 focus-visible:bg-bg-weak-50 focus-visible:ring-2 focus-visible:ring-stroke-strong-950 focus-visible:ring-inset dark:focus-visible:bg-white/[0.04] dark:hover:bg-white/[0.04]",
					expanded && "bg-bg-weak-50/60 dark:bg-white/[0.04]",
				)}
			>
				<Icon
					name="chevron-right"
					aria-hidden
					className={cn(
						"h-4 w-4 text-text-soft-400 transition-transform duration-200",
						expanded && "rotate-90 text-text-strong-950",
					)}
				/>
				<OrgCell row={row} />
				<SentCell sent={row.sent} maxSent={maxSent} />
				<span
					className="block text-right text-[13px] text-text-sub-600 tabular-nums"
					title={
						row.pending > 0
							? `${formatNumber(row.delivered)} delivered · ${formatNumber(row.pending)} still on the way`
							: `${formatNumber(row.delivered)} delivered`
					}
				>
					{formatPercent(row.deliveryRate)}
				</span>
				<BouncedCell row={row} />
				<span
					className={cn(
						"block text-right text-[13px] tabular-nums",
						row.failed > 0
							? "font-medium text-error-base"
							: "text-text-soft-400",
					)}
				>
					{formatNumber(row.failed)}
				</span>
				<span
					className="block text-right text-[13px] text-text-sub-600 tabular-nums"
					title={formatDateTime(row.lastSentAt)}
				>
					{formatRelativeTime(row.lastSentAt)}
				</span>
			</div>
			{expanded ? (
				// Pinned to the scroller's visible width so the panel is never
				// wider than a phone screen inside the min-width table.
				<div
					id={panelId}
					className="sticky left-0 w-[min(100%,calc(100vw-2rem))]"
				>
					<OrgEmailsPanel
						row={row}
						since={since}
						refreshInterval={refreshInterval}
					/>
				</div>
			) : null}
		</div>
	);
}

/**
 * "By organization": one row per sending org, busiest first. A row expands
 * inline into that org's recent emails (one open at a time).
 */
export function OrgTable({
	rows,
	isLoading,
	sort,
	order,
	onSort,
	openId,
	onToggle,
	since,
	refreshInterval,
	empty,
	footer,
	maxSent,
}: {
	rows: OrgSendingRow[];
	/**
	 * The busiest matching organization's `sent`, on any page: every bar is
	 * a share of it, so a small sender never looks like the top one.
	 */
	maxSent: number;
	isLoading: boolean;
	sort: OrgSort;
	order: SortOrder;
	onSort: (sort: OrgSort) => void;
	openId: string | null;
	onToggle: (orgId: string) => void;
	since: string;
	refreshInterval: number;
	empty: ReactNode;
	footer?: ReactNode;
}): ReactElement {
	const scale = rows.reduce((max, r) => Math.max(max, r.sent), maxSent);
	const showSkeleton = isLoading && rows.length === 0;

	return (
		<div className="w-full overflow-hidden rounded-[14px] border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/70 dark:bg-black">
			<div className="w-full overflow-x-auto">
				<div style={{ minWidth: MIN_WIDTH }}>
					<div
						style={{ gridTemplateColumns: GRID }}
						className="group/header grid items-center gap-x-3 border-stroke-soft-100 border-b bg-bg-weak-50/50 px-4 py-2 font-medium text-text-sub-600 text-xs dark:border-stroke-soft-100/70 dark:bg-bg-weak-50/40"
					>
						{COLUMNS.map((column) => (
							<div
								key={column.id}
								className={cn(
									"flex min-w-0 items-center",
									column.align === "right" && "justify-end",
								)}
							>
								<SortHeader
									column={column}
									sort={sort}
									order={order}
									onSort={onSort}
								/>
							</div>
						))}
					</div>

					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/70">
						{showSkeleton ? (
							Array.from({ length: 6 }).map((_, i) => (
								<div
									key={i}
									style={{ gridTemplateColumns: GRID }}
									className="grid items-center gap-x-3 px-4 py-3"
								>
									<Skeleton className="h-4 w-4" />
									<Skeleton className="h-4 w-40" />
									<Skeleton className="h-4 w-full" />
									<Skeleton className="ml-auto h-4 w-12" />
									<Skeleton className="ml-auto h-4 w-16" />
									<Skeleton className="ml-auto h-4 w-8" />
									<Skeleton className="ml-auto h-4 w-14" />
								</div>
							))
						) : rows.length === 0 ? (
							<div className="sticky left-0 w-[min(100%,calc(100vw-2rem))]">
								{empty}
							</div>
						) : (
							rows.map((row) => (
								<OrgRow
									key={row.organizationId}
									row={row}
									maxSent={scale}
									expanded={openId === row.organizationId}
									onToggle={onToggle}
									since={since}
									refreshInterval={refreshInterval}
								/>
							))
						)}
					</div>
				</div>
			</div>
			{footer ? (
				<div className="border-stroke-soft-100 border-t dark:border-stroke-soft-100/70">
					{footer}
				</div>
			) : null}
		</div>
	);
}
