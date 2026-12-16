"use client";

import {
	AbuseActionDrawer,
	type AbuseActionTarget,
	useAbuseActionDrawer,
} from "@fe/console/components/abuse/abuse-action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import {
	CountChip,
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import {
	HomeCardShell,
	MetricStat,
	type MetricTone,
} from "@fe/console/components/kit/stat-card";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { TableFooter } from "@fe/console/components/kit/table-footer";
import {
	RefreshButton,
	Toolbar,
	ToolbarSearch,
} from "@fe/console/components/kit/toolbar";
import { useClampPage } from "@fe/console/components/kit/use-clamp-page";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import {
	type AbuseQueueItem,
	type AbuseQueueResponse,
	type AbuseQueueStatus,
	restrictedByLabel,
} from "@fe/console/lib/abuse";
import { adminGet } from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import { Icon } from "@reloop/ui/icon";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import { Skeleton } from "@reloop/ui/skeleton";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo } from "react";
import useSWR from "swr";

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const STATUS_TABS: Array<{ value: AbuseQueueStatus; label: string }> = [
	{ value: "open", label: "Needs review" },
	{ value: "restricted", label: "Restricted" },
	{ value: "all", label: "All" },
];

function parseStatus(value: string): AbuseQueueStatus {
	return value === "restricted" || value === "all" ? value : "open";
}

function hubHref(item: AbuseQueueItem): string {
	return `/organizations/${item.organizationId}?tab=abuse`;
}

const RISK_TONE: Record<string, "red" | "orange" | "blue" | "gray"> = {
	critical: "red",
	high: "red",
	medium: "orange",
	low: "gray",
};

const columns: ColumnDef<AbuseQueueItem, unknown>[] = [
	{
		id: "org",
		header: "Organization",
		meta: { width: "minmax(240px,1.6fr)", skeleton: "h-4 w-44" },
		cell: ({ row }) => {
			const item = row.original;
			return (
				<div className="flex min-w-0 items-center gap-3">
					<div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 text-text-sub-600 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
						<Icon name="modules" className="size-4" />
					</div>
					<div className="min-w-0">
						<div className="flex min-w-0 items-center gap-1.5">
							<Link
								href={hubHref(item)}
								className="truncate font-medium text-text-strong-950 hover:underline"
							>
								{item.name || "Unnamed org"}
							</Link>
							{item.strongEvidence ? (
								<span
									className="inline-flex shrink-0 items-center gap-1 rounded bg-error-base/10 px-1.5 py-px font-medium text-[10px] text-error-base"
									title="Spamhaus DBL, Google Safe Browsing or a credential-harvest form with spoofing"
								>
									<Icon name="alert-octagon" className="size-3" />
									Strong evidence
								</span>
							) : null}
						</div>
						<p className="truncate font-mono text-[11px] text-text-sub-600">
							{item.organizationId}
						</p>
					</div>
				</div>
			);
		},
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "150px", skeleton: "h-5 w-20 rounded-full" },
		cell: ({ row }) => {
			const r = row.original.restricted;
			if (r) {
				return (
					<div className="min-w-0">
						<StatusPill status="Restricted" tone="red" />
						<p
							className="mt-0.5 truncate text-[11px] text-text-sub-600"
							title={formatDateTime(r.at)}
						>
							{restrictedByLabel(r.by)} · {formatRelativeTime(r.at)}
						</p>
					</div>
				);
			}
			return <StatusPill status={row.original.status} />;
		},
	},
	{
		id: "events",
		header: "Open events",
		meta: { width: "110px", skeleton: "h-4 w-10" },
		cell: ({ row }) => (
			<div className="text-[12px] tabular-nums">
				<span className="font-medium text-text-strong-950">
					{row.original.openEvents.toLocaleString()}
				</span>
				{row.original.highEvents24h > 0 ? (
					<span className="block text-[11px] text-error-base">
						{row.original.highEvents24h} high in 24h
					</span>
				) : null}
			</div>
		),
	},
	{
		id: "reasons",
		header: "Top reasons",
		meta: { width: "minmax(220px,1.6fr)", skeleton: "h-4 w-48" },
		cell: ({ row }) => {
			const reasons = row.original.topReasons;
			if (reasons.length === 0)
				return <span className="text-[12px] text-text-soft-400">—</span>;
			return (
				<p
					className="line-clamp-2 text-[12px] text-text-strong-950 leading-snug"
					title={reasons.join("\n")}
				>
					{reasons.join(" · ")}
				</p>
			);
		},
	},
	{
		id: "risk",
		header: "Risk",
		meta: { width: "90px", skeleton: "h-5 w-14 rounded-full" },
		cell: ({ row }) => {
			const { riskLevel, riskScore } = row.original;
			if (!riskLevel && riskScore == null)
				return <span className="text-[12px] text-text-soft-400">—</span>;
			return (
				<StatusPill
					status={`${riskLevel ?? "score"}${riskScore != null ? ` ${riskScore}` : ""}`}
					tone={RISK_TONE[riskLevel ?? ""] ?? "blue"}
				/>
			);
		},
	},
	{
		id: "last",
		header: "Last event",
		meta: { width: "100px", skeleton: "h-4 w-16" },
		cell: ({ row }) => {
			const at = row.original.lastEventAt;
			return at ? (
				<span
					className="text-[12px] text-text-sub-600 tabular-nums"
					title={formatDateTime(at)}
				>
					{formatRelativeTime(at)}
				</span>
			) : (
				<span className="text-[12px] text-text-soft-400">—</span>
			);
		},
	},
];

export default function AbuseQueuePage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [statusParam, setStatusParam] = useQueryState(
		"status",
		parseAsString.withDefault("open"),
	);
	const status = parseStatus(statusParam);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const drawer = useAbuseActionDrawer();
	const showDrawer = drawer.show;

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<AbuseQueueResponse>(
			["/abuse/queue", status, q, page, safeLimit],
			() =>
				adminGet<AbuseQueueResponse>("/abuse/queue", {
					status,
					q: q || undefined,
					limit: safeLimit,
					offset,
				}),
			{ keepPreviousData: true },
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const changeStatus = useCallback(
		(next: AbuseQueueStatus) => {
			void setStatusParam(next === "open" ? null : next);
			void setPage(null);
		},
		[setPage, setStatusParam],
	);

	const clearFilters = useCallback(() => {
		void setQ(null);
		void setPage(null);
	}, [setPage, setQ]);

	const targetFor = useCallback(
		(
			item: AbuseQueueItem,
			kind: AbuseActionTarget["kind"],
		): AbuseActionTarget => ({
			kind,
			organizationId: item.organizationId,
			name: item.name || item.organizationId,
		}),
		[],
	);

	const rowActions = useCallback(
		(item: AbuseQueueItem): OverflowAction[] => {
			const actions: OverflowAction[] = [
				{
					id: "open",
					label: "Review events",
					icon: "arrow-right",
					onSelect: () => router.push(hubHref(item)),
				},
			];
			if (item.restricted) {
				actions.push({
					id: "lift",
					label: "Lift restriction",
					icon: "check-circle",
					onSelect: () => showDrawer(targetFor(item, "lift")),
				});
			} else {
				actions.push({
					id: "restrict",
					label: "Restrict sending",
					icon: "pause",
					isDanger: true,
					onSelect: () => showDrawer(targetFor(item, "restrict")),
				});
			}
			actions.push({
				id: "ban",
				label: "Ban org and members",
				icon: "slash",
				isDanger: true,
				onSelect: () => showDrawer(targetFor(item, "ban")),
			});
			return actions;
		},
		[router, showDrawer, targetFor],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "abuse-open",
				label: "Show orgs needing review",
				icon: "alert-octagon",
				onSelect: () => changeStatus("open"),
			},
			{
				id: "abuse-restricted",
				label: "Show restricted orgs",
				icon: "pause",
				onSelect: () => changeStatus("restricted"),
			},
			{
				id: "abuse-all",
				label: "Show all abuse activity",
				icon: "list",
				onSelect: () => changeStatus("all"),
			},
		],
		[changeStatus],
	);
	useRegisterCommandActions("abuse", "Abuse queue", commandActions);

	const stats = data?.stats;
	const metrics = useMemo<
		Array<{ label: string; value: number; hint: string; tone: MetricTone }>
	>(() => {
		const open = stats?.openOrgs ?? 0;
		const restricted = stats?.restrictedOrgs ?? 0;
		const events = stats?.eventsToday ?? 0;
		const auto = stats?.autoRestrictionsToday ?? 0;
		return [
			{
				label: "Needs review",
				value: open,
				hint: "Orgs with open events",
				tone: open > 0 ? "warning" : "default",
			},
			{
				label: "Restricted",
				value: restricted,
				hint: "Sending paused for abuse",
				tone: restricted > 0 ? "error" : "default",
			},
			{
				label: "Events today",
				value: events,
				hint: "Phishing / scam detections",
				tone: "default",
			},
			{
				label: "Auto-restrictions today",
				value: auto,
				hint: "Restricted without an admin",
				tone: auto > 0 ? "warning" : "default",
			},
		];
	}, [stats]);

	const isFiltered = Boolean(q);

	return (
		<PageContainer>
			<PageHeader
				title="Abuse queue"
				meta={
					data ? <CountChip>{total.toLocaleString()} orgs</CountChip> : null
				}
				description="Organizations whose emails looked like phishing or scams. Restrict pauses sending and tells the customer why; lift it once reviewed. Ban only for egregious cases."
			/>

			<HomeCardShell innerClassName="grid grid-cols-2 divide-stroke-soft-100 lg:grid-cols-4 lg:divide-x dark:divide-stroke-soft-100/40">
				{metrics.map((m) => (
					<div key={m.label} className="p-4">
						{stats ? (
							<MetricStat
								label={m.label}
								value={m.value.toLocaleString()}
								hint={m.hint}
								tone={m.tone}
							/>
						) : (
							<div className="flex flex-col gap-2">
								<Skeleton className="h-2.5 w-20" />
								<Skeleton className="h-6 w-10" />
								<Skeleton className="h-3 w-28" />
							</div>
						)}
					</div>
				))}
			</HomeCardShell>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload the abuse queue and stats."
					/>
				}
			>
				<SegmentedControl.Root
					value={status}
					onValueChange={(v) => changeStatus(parseStatus(v))}
				>
					<SegmentedControl.List
						aria-label="Queue status"
						className="h-8 rounded-xl dark:bg-white/[0.06]"
					>
						{STATUS_TABS.map((t) => (
							<SegmentedControl.Trigger
								key={t.value}
								value={t.value}
								className="cursor-pointer px-2.5 text-xs"
							>
								{t.label}
							</SegmentedControl.Trigger>
						))}
					</SegmentedControl.List>
				</SegmentedControl.Root>
				<ToolbarSearch
					placeholder="Search organization…"
					ariaLabel="Search abuse queue"
				/>
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load the abuse queue"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(item) => item.organizationId}
					isLoading={isLoading}
					loadingRows={8}
					minWidth={1000}
					getRowHref={hubHref}
					isRowActive={(item) =>
						drawer.open && drawer.target?.organizationId === item.organizationId
					}
					renderRowActions={(item) => (
						<OverflowActionsMenu
							actions={rowActions(item)}
							label={`Actions for ${item.name || item.organizationId}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "shield-check"}
							title={
								isFiltered
									? "No organizations match"
									: status === "restricted"
										? "No restricted organizations"
										: "Nothing to review"
							}
							description={
								isFiltered
									? "Try another search."
									: "Phishing and scam detections show up here as they happen."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="organizations"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			<AbuseActionDrawer
				target={drawer.target}
				open={drawer.open}
				onClose={drawer.close}
			/>
		</PageContainer>
	);
}
