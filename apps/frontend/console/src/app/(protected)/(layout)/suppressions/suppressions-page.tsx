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
import {
	adminErrorMessage,
	adminGet,
	adminPost,
} from "@fe/console/lib/admin-api";
import { formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type SuppressionItem = {
	id: string;
	email: string;
	status: string;
	suppressionReason: "hard_bounce" | "spam_complaint" | "mailbox_full" | null;
	suppressedAt: string | null;
	updatedAt: string;
	organizationId: string;
	organizationName: string;
};

type SuppressionsResponse = { items: SuppressionItem[]; total: number };

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const REASON_LABEL: Record<string, string> = {
	hard_bounce: "Hard bounce",
	spam_complaint: "Spam complaint",
	mailbox_full: "Mailbox full",
	blocked: "Blocked",
};

const REASON_OPTIONS = [
	{ label: "Hard bounce", value: "hard_bounce" },
	{ label: "Spam complaint", value: "spam_complaint" },
	{ label: "Mailbox full", value: "mailbox_full" },
	{ label: "Blocked", value: "blocked" },
];

const columns: ColumnDef<SuppressionItem, unknown>[] = [
	{
		id: "email",
		header: "Email",
		meta: { width: "minmax(220px,1.4fr)", skeleton: "h-4 w-44" },
		cell: ({ row }) => (
			<span
				className="block truncate font-medium text-text-strong-950"
				title={row.original.email}
			>
				{row.original.email}
			</span>
		),
	},
	{
		id: "organization",
		header: "Organization",
		meta: { width: "minmax(160px,1fr)", skeleton: "h-4 w-28" },
		cell: ({ row }) => (
			<Link
				href={`/organizations/${row.original.organizationId}`}
				className="block truncate text-text-sub-600 underline decoration-dotted underline-offset-2 transition-colors hover:text-text-strong-950"
			>
				{row.original.organizationName}
			</Link>
		),
	},
	{
		id: "reason",
		header: "Reason",
		meta: { width: "140px", skeleton: "h-5 w-20 rounded-full" },
		cell: ({ row }) => {
			const reason = row.original.suppressionReason;
			return (
				<StatusPill
					status={REASON_LABEL[reason ?? "blocked"] ?? ""}
					tone={reason === "spam_complaint" ? "red" : "orange"}
				/>
			);
		},
	},
	{
		id: "suppressed",
		header: "Suppressed",
		meta: { width: "110px", skeleton: "h-4 w-16" },
		cell: ({ row }) => {
			const at = row.original.suppressedAt ?? row.original.updatedAt;
			return (
				<span className="text-[12px] text-text-sub-600 tabular-nums" title={at}>
					{formatRelativeTime(at)}
				</span>
			);
		},
	},
];

export default function SuppressionsPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [reason, setReason] = useQueryState(
		"reason",
		parseAsString.withDefault(""),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const [removeTarget, setRemoveTarget] = useState<SuppressionItem | null>(
		null,
	);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<SuppressionsResponse>(
			["/suppressions", q, reason, page, safeLimit],
			() =>
				adminGet<SuppressionsResponse>("/suppressions", {
					q: q || undefined,
					reason: reason || undefined,
					limit: safeLimit,
					offset,
				}),
			{ keepPreviousData: true },
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const isFiltered = Boolean(q || reason);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setReason(null);
		void setPage(null);
	}, [setPage, setQ, setReason]);

	const filterReason = useCallback(
		(value: string | null) => {
			void setReason(value);
			void setPage(null);
		},
		[setPage, setReason],
	);

	const rowActions = useCallback(
		(s: SuppressionItem): OverflowAction[] => [
			{
				id: "copy",
				label: "Copy email",
				icon: "copy",
				onSelect: () => {
					navigator.clipboard.writeText(s.email).then(
						() => toast.success("Email copied to clipboard"),
						() => toast.error("Failed to copy to clipboard"),
					);
				},
			},
			{
				id: "org",
				label: "Open org hub",
				icon: "layout-grid",
				onSelect: () => router.push(`/organizations/${s.organizationId}`),
			},
			{
				id: "remove",
				label: "Remove suppression",
				icon: "trash",
				isDanger: true,
				onSelect: () => setRemoveTarget(s),
			},
		],
		[router],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			...REASON_OPTIONS.map((o) => ({
				id: `suppressions-${o.value}`,
				label: `Show ${o.label.toLowerCase()} suppressions`,
				icon: "search",
				onSelect: () => filterReason(o.value),
			})),
			{
				id: "suppressions-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, filterReason],
	);
	useRegisterCommandActions("suppressions", "Suppressions", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Suppressions"
				meta={
					data ? (
						<CountChip>
							{total.toLocaleString()} suppressed
							{reason ? ` · ${REASON_LABEL[reason] ?? reason}` : ""}
						</CountChip>
					) : null
				}
				description="Addresses no organization can send to, after a hard bounce, full mailbox, spam complaint or manual block. Suppression is enforced platform-wide by email."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload suppressions from the server."
					/>
				}
			>
				<ToolbarSearch placeholder="Search email" ariaLabel="Search email" />
				<FilterChip
					title="Reason"
					multiple={false}
					options={REASON_OPTIONS}
					selectedValues={reason ? [reason] : []}
					onSelectedValuesChange={(values) => filterReason(values[0] ?? null)}
				/>
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load suppressions"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(s) => s.id}
					isLoading={isLoading}
					loadingRows={8}
					minWidth={720}
					isRowActive={(s) => s.id === removeTarget?.id}
					renderRowActions={(s) => (
						<OverflowActionsMenu
							actions={rowActions(s)}
							label={`Actions for ${s.email}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "shield-check"}
							title={
								isFiltered ? "No suppressions found" : "No suppressed addresses"
							}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Addresses appear here after a hard bounce, spam complaint or manual block."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="suppressions"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			<ActionDrawer
				open={Boolean(removeTarget)}
				onClose={() => setRemoveTarget(null)}
				title={
					removeTarget
						? `Remove ${removeTarget.email} from the suppression list?`
						: "Remove suppression"
				}
				description="Clears the suppression for this address in every organization, so any org can send to it again. If it bounces or reports spam again it will be suppressed again."
				confirmLabel="Remove suppression"
				onConfirm={async () => {
					if (!removeTarget) return;
					try {
						const result = await adminPost<{ cleared: number }>(
							`/suppressions/${removeTarget.id}/remove`,
						);
						toast.success(
							`${removeTarget.email} removed from ${result.cleared} organization${result.cleared === 1 ? "" : "s"}`,
						);
						setRemoveTarget(null);
						mutate();
					} catch (error) {
						toast.error(adminErrorMessage(error));
					}
				}}
			/>
		</PageContainer>
	);
}
