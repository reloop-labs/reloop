"use client";

import { DataTable } from "@fe/console/components/kit/data-table";
import { KitDrawer } from "@fe/console/components/kit/drawer";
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
import { adminGet } from "@fe/console/lib/admin-api";
import { isSystemActor, SYSTEM_ACTOR_LABEL } from "@fe/console/lib/audit-actor";
import {
	formatDateTime,
	formatRelativeTime,
	truncateId,
} from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type AuditItem = {
	id: string;
	actorUserId: string;
	actorEmail: string | null;
	actorName: string | null;
	action: string;
	resourceType: string;
	resourceId: string | null;
	organizationId: string | null;
	metadata: Record<string, unknown> | null;
	createdAt: string;
};

type AuditResponse = { items: AuditItem[]; total: number };

/** The API returns the latest N events; search and filters run client-side. */
const FETCH_LIMIT = 150;
const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [25, 50, 100];

function copyText(value: string, label: string): void {
	void navigator.clipboard
		.writeText(value)
		.then(() => toast.success(`${label} copied`))
		.catch(() => toast.error("Could not copy"));
}

/** `onOpen` makes the action a button so the details drawer is keyboard-reachable. */
function buildColumns(
	onOpen: (item: AuditItem) => void,
): ColumnDef<AuditItem, unknown>[] {
	return [
		{
			id: "when",
			header: "When",
			meta: { width: "130px", skeleton: "h-4 w-20" },
			cell: ({ row }) => (
				<div className="min-w-0" title={formatDateTime(row.original.createdAt)}>
					<p className="font-medium text-[12px] text-text-strong-950 tabular-nums">
						{formatRelativeTime(row.original.createdAt)}
					</p>
					<p className="truncate text-[11px] text-text-soft-400 tabular-nums">
						{formatDateTime(row.original.createdAt)}
					</p>
				</div>
			),
		},
		{
			id: "actor",
			header: "Actor",
			meta: { width: "minmax(170px,1fr)", skeleton: "h-4 w-32" },
			cell: ({ row }) => {
				const item = row.original;
				return (
					<div className="min-w-0">
						{isSystemActor(item.actorUserId) ? (
							<span className="block truncate font-medium text-text-strong-950">
								{SYSTEM_ACTOR_LABEL}
							</span>
						) : (
							<Link
								href={`/users/${item.actorUserId}`}
								className="block truncate font-medium text-text-strong-950 hover:underline"
							>
								{item.actorName || truncateId(item.actorUserId, 12)}
							</Link>
						)}
						<p className="truncate text-[12px] text-text-sub-600">
							{item.actorEmail || "-"}
						</p>
					</div>
				);
			},
		},
		{
			id: "action",
			header: "Action",
			meta: { width: "minmax(160px,1fr)", skeleton: "h-5 w-28 rounded-md" },
			cell: ({ row }) => (
				<button
					type="button"
					onClick={() => onOpen(row.original)}
					title="View details"
					className="inline-block max-w-full truncate rounded-md bg-bg-weak-50 px-1.5 py-0.5 text-left align-middle font-mono text-[11px] text-text-strong-950 transition-colors hover:bg-bg-soft-200 dark:bg-white/[0.06] dark:hover:bg-white/[0.1]"
				>
					{row.original.action}
				</button>
			),
		},
		{
			id: "resource",
			header: "Resource",
			meta: { width: "minmax(150px,0.9fr)", skeleton: "h-5 w-20 rounded-full" },
			cell: ({ row }) => (
				<div className="min-w-0">
					<StatusPill status={row.original.resourceType} tone="blue" />
					<p className="mt-1 truncate font-mono text-[11px] text-text-sub-600">
						{row.original.resourceId
							? truncateId(row.original.resourceId, 16)
							: "-"}
					</p>
				</div>
			),
		},
		{
			id: "org",
			header: "Org",
			meta: { width: "90px", skeleton: "h-4 w-14" },
			cell: ({ row }) =>
				row.original.organizationId ? (
					<Link
						href={`/organizations/${row.original.organizationId}`}
						className="font-medium text-[12px] text-text-strong-950 hover:underline"
					>
						Open hub
					</Link>
				) : (
					<span className="text-text-soft-400">-</span>
				),
		},
		{
			id: "details",
			header: "Details",
			meta: { width: "minmax(160px,1.2fr)", skeleton: "h-4 w-32" },
			cell: ({ row }) =>
				row.original.metadata ? (
					<p className="truncate font-mono text-[11px] text-text-sub-600">
						{JSON.stringify(row.original.metadata)}
					</p>
				) : (
					<span className="text-text-soft-400">-</span>
				),
		},
	];
}

export default function AuditPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [resourceType, setResourceType] = useQueryState(
		"resource",
		parseAsString.withDefault(""),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const [detail, setDetail] = useState<AuditItem | null>(null);
	const tableColumns = useMemo(() => buildColumns(setDetail), []);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<AuditResponse>("/audit", () =>
			adminGet<AuditResponse>("/audit", { limit: FETCH_LIMIT }),
		);

	const filtered = useMemo(() => {
		const items = data?.items ?? [];
		const needle = q.trim().toLowerCase();
		return items.filter((item) => {
			if (resourceType && item.resourceType !== resourceType) return false;
			if (!needle) return true;
			const hay = [
				item.action,
				item.actorEmail,
				item.actorName,
				item.resourceType,
				item.resourceId,
				item.organizationId,
				item.metadata ? JSON.stringify(item.metadata) : "",
			]
				.filter(Boolean)
				.join(" ")
				.toLowerCase();
			return hay.includes(needle);
		});
	}, [data?.items, q, resourceType]);

	const resourceOptions = useMemo(() => {
		const counts = new Map<string, number>();
		for (const item of data?.items ?? []) {
			counts.set(item.resourceType, (counts.get(item.resourceType) ?? 0) + 1);
		}
		return Array.from(counts.entries())
			.sort(([a], [b]) => a.localeCompare(b))
			.map(([value, count]) => ({ label: value, value, count }));
	}, [data?.items]);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const totalPages = Math.max(1, Math.ceil(filtered.length / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);
	const pageItems = useMemo(() => {
		const start = Math.max(0, (page - 1) * safeLimit);
		return filtered.slice(start, start + safeLimit);
	}, [filtered, page, safeLimit]);

	const isFiltered = Boolean(q || resourceType);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setResourceType(null);
		void setPage(null);
	}, [setPage, setQ, setResourceType]);

	const rowActions = useCallback(
		(item: AuditItem): OverflowAction[] => {
			const actions: OverflowAction[] = [
				{
					id: "details",
					label: "View details",
					icon: "eye-outline",
					onSelect: () => setDetail(item),
				},
			];
			if (item.organizationId) {
				const orgId = item.organizationId;
				actions.push({
					id: "org",
					label: "Open organization hub",
					icon: "arrow-right",
					onSelect: () => router.push(`/organizations/${orgId}`),
				});
			}
			if (!isSystemActor(item.actorUserId)) {
				actions.push({
					id: "actor",
					label: "Open actor",
					icon: "user",
					onSelect: () => router.push(`/users/${item.actorUserId}`),
				});
			}
			if (item.resourceId) {
				const resourceId = item.resourceId;
				actions.push({
					id: "copy-resource",
					label: "Copy resource ID",
					icon: "copy",
					onSelect: () => copyText(resourceId, "Resource ID"),
				});
			}
			return actions;
		},
		[router],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "audit-clear-filters",
				label: "Clear audit filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters],
	);
	useRegisterCommandActions("audit", "Audit log", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Audit log"
				meta={
					data ? (
						<CountChip>{data.total.toLocaleString()} total</CountChip>
					) : null
				}
				description="Every privileged console action: who did what, on which resource, and why when a reason was provided."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload the latest admin actions."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Filter actor, action, id…"
					ariaLabel="Filter audit events"
				/>
				<FilterChip
					title="Resource"
					multiple={false}
					showSearch={resourceOptions.length > 8}
					options={resourceOptions}
					selectedValues={resourceType ? [resourceType] : []}
					onSelectedValuesChange={(values) => {
						void setResourceType(values[0] ?? null);
						void setPage(null);
					}}
				/>
				{data ? (
					<span className="text-[12px] text-text-soft-400 max-sm:hidden">
						{isFiltered
							? `${filtered.length} of the latest ${data.items.length} events`
							: `Latest ${data.items.length} events`}
					</span>
				) : null}
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load the audit log"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={pageItems}
					columns={tableColumns}
					getRowId={(item) => item.id}
					isLoading={isLoading}
					loadingRows={8}
					onRowSelect={setDetail}
					isRowActive={(item) => item.id === detail?.id}
					renderRowActions={(item) => (
						<OverflowActionsMenu
							actions={rowActions(item)}
							label={`Actions for ${item.action}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "audit"}
							title={isFiltered ? "No matching events" : "No admin actions yet"}
							description={
								isFiltered
									? "Search and filters apply to the latest events loaded."
									: "Privileged console actions are recorded here."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={filtered.length}
							isLoading={isLoading || isValidating}
							itemName="events"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			<KitDrawer
				open={Boolean(detail)}
				onOpenChange={(open) => {
					if (!open) setDetail(null);
				}}
				title={
					detail ? (
						<code className="font-mono text-[14px]">{detail.action}</code>
					) : (
						"Event"
					)
				}
				description={
					detail
						? `${formatDateTime(detail.createdAt)} · ${formatRelativeTime(detail.createdAt)}`
						: undefined
				}
				footer={
					detail?.organizationId ? (
						<Button.Root
							asChild
							variant="neutral"
							mode="stroke"
							size="small"
							className="rounded-xl"
						>
							<Link href={`/organizations/${detail.organizationId}`}>
								Open organization hub
							</Link>
						</Button.Root>
					) : null
				}
			>
				{detail ? (
					<div className="space-y-5">
						<dl className="grid grid-cols-[110px_1fr] gap-x-3 gap-y-2.5 text-[12px]">
							<dt className="text-text-soft-400">Actor</dt>
							<dd className="min-w-0">
								{isSystemActor(detail.actorUserId) ? (
									<span className="font-medium text-text-strong-950">
										{SYSTEM_ACTOR_LABEL}
									</span>
								) : (
									<Link
										href={`/users/${detail.actorUserId}`}
										className="font-medium text-text-strong-950 hover:underline"
									>
										{detail.actorName || truncateId(detail.actorUserId, 12)}
									</Link>
								)}
								{detail.actorEmail ? (
									<span className="block truncate text-text-sub-600">
										{detail.actorEmail}
									</span>
								) : null}
							</dd>
							<dt className="text-text-soft-400">Resource</dt>
							<dd>
								<StatusPill status={detail.resourceType} tone="blue" />
							</dd>
							<dt className="text-text-soft-400">Resource ID</dt>
							<dd className="break-all font-mono text-[11px] text-text-strong-950">
								{detail.resourceId ?? "-"}
							</dd>
							<dt className="text-text-soft-400">Organization</dt>
							<dd className="break-all font-mono text-[11px] text-text-strong-950">
								{detail.organizationId ?? "-"}
							</dd>
							<dt className="text-text-soft-400">Event ID</dt>
							<dd className="break-all font-mono text-[11px] text-text-strong-950">
								{detail.id}
							</dd>
						</dl>

						<div className="space-y-1.5">
							<div className="flex items-center justify-between">
								<p className="font-medium text-[12px] text-text-sub-600">
									Metadata
								</p>
								{detail.metadata ? (
									<Button.Root
										variant="neutral"
										mode="ghost"
										size="xxsmall"
										className="gap-1 rounded-lg"
										onClick={() =>
											copyText(
												JSON.stringify(detail.metadata, null, 2),
												"Metadata",
											)
										}
									>
										Copy JSON
									</Button.Root>
								) : null}
							</div>
							{detail.metadata ? (
								<pre className="max-h-[50vh] overflow-auto whitespace-pre-wrap break-all rounded-xl border border-stroke-soft-100 bg-bg-weak-50 p-3 font-mono text-[11px] text-text-strong-950 leading-relaxed dark:border-stroke-soft-100/40 dark:bg-white/[0.03]">
									{JSON.stringify(detail.metadata, null, 2)}
								</pre>
							) : (
								<p className="text-[12px] text-text-soft-400">No metadata.</p>
							)}
						</div>
					</div>
				) : null}
			</KitDrawer>
		</PageContainer>
	);
}
