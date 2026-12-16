"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import { FilterChip } from "@fe/console/components/kit/filter-chip";
import {
	type OverflowAction,
	OverflowActionsMenu,
} from "@fe/console/components/kit/overflow-actions-menu";
import {
	CountChip,
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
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
import { SuspectionDrawer } from "@fe/console/components/suspection-drawer";
import { adminGet, adminPatch } from "@fe/console/lib/admin-api";
import { formatNumber, formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type OrgItem = {
	id: string;
	name: string;
	slug: string;
	status: string;
	memberCount: number;
	domainCount: number;
	creditsRemaining: number | null;
	prepaidCredits: number | null;
	billingEmail: string | null;
	createdAt: string;
	planId: string | null;
	isSuspect?: boolean;
	suspectReason?: string | null;
	suspectSeverity?: "low" | "medium" | "high" | "critical" | null;
	suspectCategory?: "spam" | "phishing" | "fraud" | "abuse" | "other" | null;
	suspectUpdatedAt?: string | null;
};

type OrgsResponse = { items: OrgItem[]; total: number };

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const PLAN_LABEL: Record<string, string> = {
	free: "Free",
	individual: "Pro",
	startup: "Growth",
	enterprise: "Enterprise",
	payg: "Pay as you go",
};
function planLabel(planId?: string | null): string {
	return PLAN_LABEL[planId ?? "free"] ?? planId ?? "Free";
}

/** `status=suspect` is the "Suspects only" view (sent as `isSuspect=true`). */
const STATUS_OPTIONS = [
	{ label: "Active", value: "active" },
	{ label: "Suspended", value: "suspended" },
	{ label: "Deleted", value: "deleted" },
	{ label: "Suspects only", value: "suspect" },
];

const PLAN_OPTIONS = [
	{ label: "Free", value: "free" },
	{ label: "Pro", value: "individual" },
	{ label: "Growth", value: "startup" },
	{ label: "Enterprise", value: "enterprise" },
];

const columns: ColumnDef<OrgItem, unknown>[] = [
	{
		id: "organization",
		header: "Organization",
		meta: { width: "minmax(240px,1.6fr)", skeleton: "h-4 w-40" },
		cell: ({ row }) => {
			const org = row.original;
			return (
				<div className="min-w-0">
					<Link
						href={`/organizations/${org.id}`}
						className="block truncate font-medium text-text-strong-950 hover:underline"
					>
						{org.name}
					</Link>
					<p className="truncate text-[12px] text-text-sub-600">
						{org.slug}
						{org.billingEmail ? ` · ${org.billingEmail}` : ""}
					</p>
				</div>
			);
		},
	},
	{
		id: "status",
		header: "Status",
		meta: { width: "150px", skeleton: "h-5 w-16 rounded-full" },
		cell: ({ row }) => {
			const org = row.original;
			return (
				<div className="flex flex-col items-start gap-1">
					<StatusPill status={org.status} />
					{org.isSuspect ? (
						<StatusPill
							status={
								org.suspectCategory
									? `suspect (${org.suspectCategory})`
									: "suspect"
							}
							tone="red"
						/>
					) : null}
				</div>
			);
		},
	},
	{
		id: "plan",
		header: "Plan",
		meta: { width: "110px", skeleton: "h-5 w-14 rounded-full" },
		cell: ({ row }) => {
			const planId = row.original.planId;
			const isPaid =
				planId === "individual" ||
				planId === "startup" ||
				planId === "enterprise";
			return (
				<StatusPill
					status={planLabel(planId)}
					tone={isPaid ? "green" : "gray"}
				/>
			);
		},
	},
	{
		id: "members",
		header: "Members",
		meta: { width: "80px", skeleton: "h-4 w-8" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				{row.original.memberCount}
			</span>
		),
	},
	{
		id: "domains",
		header: "Domains",
		meta: { width: "80px", skeleton: "h-4 w-8" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				{row.original.domainCount}
			</span>
		),
	},
	{
		id: "credits",
		header: "Credits",
		meta: { width: "minmax(140px,1fr)", skeleton: "h-4 w-20" },
		cell: ({ row }) => {
			const org = row.original;
			return (
				<span className="text-text-strong-950 tabular-nums">
					{formatNumber(org.creditsRemaining)}
					{org.prepaidCredits ? (
						<span className="ml-1 text-[11px] text-text-sub-600">
							+ {formatNumber(org.prepaidCredits)} prepaid
						</span>
					) : null}
				</span>
			);
		},
	},
	{
		id: "createdAt",
		header: "Created",
		meta: { width: "100px", skeleton: "h-4 w-16" },
		cell: ({ row }) => (
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={row.original.createdAt}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
];

export default function OrganizationsPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault(""),
	);
	const [plan, setPlan] = useQueryState("plan", parseAsString.withDefault(""));
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const [suspendTarget, setSuspendTarget] = useState<OrgItem | null>(null);
	const [suspectTarget, setSuspectTarget] = useState<OrgItem | null>(null);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const isSuspectOnly = status === "suspect";
	const effectiveStatus = isSuspectOnly ? undefined : status || undefined;

	const { data, error, isLoading, isValidating, mutate } = useSWR<OrgsResponse>(
		["/organizations", q, status, plan, page, safeLimit],
		() =>
			adminGet<OrgsResponse>("/organizations", {
				q: q || undefined,
				status: effectiveStatus,
				plan: plan || undefined,
				isSuspect: isSuspectOnly ? true : undefined,
				limit: safeLimit,
				offset,
			}),
		{ keepPreviousData: true },
	);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const isFiltered = Boolean(q || status || plan);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setStatus(null);
		void setPlan(null);
		void setPage(null);
	}, [setPage, setPlan, setQ, setStatus]);

	const setSingleFilter = useCallback(
		(setter: (v: string | null) => Promise<URLSearchParams>) =>
			(values: string[]) => {
				void setter(values[0] ?? null);
				void setPage(null);
			},
		[setPage],
	);

	const reactivate = useCallback(
		async (org: OrgItem) => {
			try {
				await adminPatch(`/organizations/${org.id}/status`, {
					status: "active",
					reason: "Reactivated by admin",
				});
				toast.success("Organization reactivated");
				void mutate();
			} catch {
				toast.error("Failed to reactivate organization");
			}
		},
		[mutate],
	);

	const rowActions = useCallback(
		(org: OrgItem): OverflowAction[] => [
			{
				id: "open",
				label: "Open hub",
				icon: "arrow-right",
				onSelect: () => router.push(`/organizations/${org.id}`),
			},
			{
				id: "suspect",
				label: org.isSuspect ? "Edit suspect status" : "Mark as suspect",
				icon: "shield",
				onSelect: () => setSuspectTarget(org),
			},
			org.status === "suspended"
				? {
						id: "reactivate",
						label: "Reactivate",
						icon: "rotate-cw",
						onSelect: () => void reactivate(org),
					}
				: {
						id: "suspend",
						label: "Suspend",
						icon: "slash",
						isDanger: true,
						onSelect: () => setSuspendTarget(org),
					},
		],
		[reactivate, router],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "orgs-suspects-only",
				label: "Show suspects only",
				icon: "shield",
				onSelect: () => {
					void setStatus("suspect");
					void setPage(null);
				},
			},
			{
				id: "orgs-suspended",
				label: "Show suspended organizations",
				icon: "slash",
				onSelect: () => {
					void setStatus("suspended");
					void setPage(null);
				},
			},
			{
				id: "orgs-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, setPage, setStatus],
	);
	useRegisterCommandActions("organizations", "Organizations", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Organizations"
				meta={
					data ? <CountChip>{total.toLocaleString()} total</CountChip> : null
				}
				description="Open any row for the full hub: members, domains, API keys, templates, emails, webhooks, support, and audit."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload organizations from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Search name or slug…"
					ariaLabel="Search organizations"
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={setSingleFilter(setStatus)}
				/>
				<FilterChip
					title="Plan"
					multiple={false}
					options={PLAN_OPTIONS}
					selectedValues={plan ? [plan] : []}
					onSelectedValuesChange={setSingleFilter(setPlan)}
				/>
			</Toolbar>

			{suspendTarget ? (
				<ActionDrawer
					open
					title={`Suspend ${suspendTarget.name}?`}
					description="Members will lose access until reactivated. This action is audit-logged."
					confirmLabel="Suspend organization"
					destructive
					onClose={() => setSuspendTarget(null)}
					onConfirm={async () => {
						try {
							await adminPatch(`/organizations/${suspendTarget.id}/status`, {
								status: "suspended",
								reason: "Suspended by platform admin",
							});
							toast.success("Organization suspended");
							setSuspendTarget(null);
							void mutate();
						} catch {
							toast.error("Failed to suspend organization");
						}
					}}
				/>
			) : null}

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load organizations"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(org) => org.id}
					isLoading={isLoading}
					loadingRows={8}
					getRowHref={(org) => `/organizations/${org.id}`}
					isRowActive={(org) =>
						org.id === suspendTarget?.id || org.id === suspectTarget?.id
					}
					renderRowActions={(org) => (
						<OverflowActionsMenu
							actions={rowActions(org)}
							label={`Actions for ${org.name}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "modules"}
							title={
								isFiltered ? "No organizations found" : "No organizations yet"
							}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Organizations appear here as customers sign up."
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

			{suspectTarget ? (
				<SuspectionDrawer
					open={Boolean(suspectTarget)}
					onOpenChange={(open) => !open && setSuspectTarget(null)}
					entityType="organization"
					entityId={suspectTarget.id}
					entityName={suspectTarget.name}
					entityIdentifier={suspectTarget.slug}
					initialIsSuspect={suspectTarget.isSuspect}
					initialReason={suspectTarget.suspectReason}
					initialSeverity={suspectTarget.suspectSeverity}
					initialCategory={suspectTarget.suspectCategory}
					associatedCount={suspectTarget.memberCount}
					onSuccess={() => mutate()}
				/>
			) : null}
		</PageContainer>
	);
}
