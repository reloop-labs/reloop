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
import {
	RefreshButton,
	Toolbar,
	ToolbarSearch,
} from "@fe/console/components/kit/toolbar";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { adminGet, adminPatch, adminPost } from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import { Icon } from "@reloop/ui/icon";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type DomainItem = {
	id: string;
	domain: string;
	status: string;
	organizationId: string;
	organizationName: string;
	systemVerified: boolean;
	sendingBlockedAt: string | null;
	sendingBlockedMessage: string | null;
	sendingBlockedSource: string | null;
	createdAt: string;
};

type DomainsResponse = { items: DomainItem[]; total: number };

const STATUS_OPTIONS = [
	{ label: "Active", value: "active" },
	{ label: "Pending", value: "pending" },
	{ label: "Verifying", value: "verifying" },
	{ label: "Failed", value: "failed" },
	{ label: "Suspended", value: "suspended" },
];

const BLOCK_MESSAGE_MAX = 500;

export default function DomainsPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault(""),
	);
	const [suspendTarget, setSuspendTarget] = useState<DomainItem | null>(null);
	const [verifyingId, setVerifyingId] = useState<string | null>(null);
	const [blockTarget, setBlockTarget] = useState<DomainItem | null>(null);
	const [blockMessage, setBlockMessage] = useState("");

	const { data, error, isLoading, mutate } = useSWR<DomainsResponse>(
		["/domains", q, status],
		() =>
			adminGet<DomainsResponse>("/domains", {
				q: q || undefined,
				status: status || undefined,
				limit: 50,
			}),
		{ keepPreviousData: true },
	);

	const isFiltered = Boolean(q || status);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setStatus(null);
	}, [setQ, setStatus]);

	const reverify = useCallback(
		async (d: DomainItem) => {
			try {
				setVerifyingId(d.id);
				await adminPost(`/domains/${d.id}/verify`);
				toast.success(`Reverification started for ${d.domain}`);
				void mutate();
			} catch {
				toast.error("Failed to start reverification");
			} finally {
				setVerifyingId(null);
			}
		},
		[mutate],
	);

	const unblock = useCallback(
		async (d: DomainItem) => {
			try {
				await adminPost(`/domains/${d.id}/unblock`);
				toast.success(`Sending unblocked for ${d.domain}`);
				void mutate();
			} catch {
				toast.error("Failed to unblock domain");
			}
		},
		[mutate],
	);

	const reactivate = useCallback(
		async (d: DomainItem) => {
			try {
				await adminPatch(`/domains/${d.id}/status`, {
					status: "active",
					reason: "Reactivated by admin",
				});
				toast.success("Domain reactivated");
				void mutate();
			} catch {
				toast.error("Failed to reactivate domain");
			}
		},
		[mutate],
	);

	const rowActions = useCallback(
		(d: DomainItem): OverflowAction[] => [
			{
				id: "org",
				label: "Open org hub",
				icon: "arrow-right",
				onSelect: () => router.push(`/organizations/${d.organizationId}`),
			},
			{
				id: "reverify",
				label: verifyingId === d.id ? "Verifying…" : "Reverify DNS",
				icon: "refresh-cw",
				disabled: verifyingId === d.id,
				onSelect: () => void reverify(d),
			},
			d.sendingBlockedAt
				? {
						id: "unblock",
						label: "Unblock sending",
						icon: "send",
						onSelect: () => void unblock(d),
					}
				: {
						id: "block",
						label: "Block sending",
						icon: "bell-off",
						isDanger: true,
						onSelect: () => {
							setBlockMessage("");
							setBlockTarget(d);
						},
					},
			d.status === "suspended"
				? {
						id: "reactivate",
						label: "Reactivate",
						icon: "rotate-cw",
						onSelect: () => void reactivate(d),
					}
				: {
						id: "suspend",
						label: "Suspend",
						icon: "slash",
						isDanger: true,
						onSelect: () => setSuspendTarget(d),
					},
		],
		[reactivate, reverify, router, unblock, verifyingId],
	);

	const columns = useMemo<ColumnDef<DomainItem, unknown>[]>(
		() => [
			{
				id: "domain",
				header: "Domain",
				meta: { width: "minmax(240px,1.6fr)", skeleton: "h-4 w-40" },
				cell: ({ row }) => {
					const d = row.original;
					return (
						<div className="min-w-0">
							<p className="truncate font-medium text-text-strong-950">
								{d.domain}
							</p>
							{d.sendingBlockedAt ? (
								<p
									className="mt-0.5 flex min-w-0 items-center gap-1 text-[12px] text-error-base"
									title={d.sendingBlockedMessage ?? undefined}
								>
									<Icon name="bell-off" className="size-3 shrink-0" />
									<span className="truncate">
										{d.sendingBlockedSource === "spamhaus"
											? "Blocked by Spamhaus DBL"
											: "Sending blocked"}{" "}
										· {d.sendingBlockedMessage}
									</span>
								</p>
							) : null}
						</div>
					);
				},
			},
			{
				id: "organization",
				header: "Organization",
				meta: { width: "minmax(160px,1fr)", skeleton: "h-4 w-28" },
				cell: ({ row }) => (
					<Link
						href={`/organizations/${row.original.organizationId}`}
						className="block truncate text-text-strong-950 hover:underline"
					>
						{row.original.organizationName}
					</Link>
				),
			},
			{
				id: "status",
				header: "Status",
				meta: { width: "110px", skeleton: "h-5 w-16 rounded-full" },
				cell: ({ row }) => <StatusPill status={row.original.status} />,
			},
			{
				id: "verified",
				header: "Verified",
				meta: { width: "100px", skeleton: "h-4 w-10" },
				cell: ({ row }) => {
					const d = row.original;
					if (verifyingId === d.id) {
						return (
							<span className="inline-flex items-center gap-1 text-[12px] text-text-sub-600">
								<Icon name="refresh-cw" className="size-3 animate-spin" />
								Checking
							</span>
						);
					}
					return d.systemVerified ? (
						<span className="inline-flex items-center gap-1 text-[12px] text-success-base">
							<Icon name="check-circle" className="size-3.5" />
							Yes
						</span>
					) : (
						<span className="text-[12px] text-text-soft-400">No</span>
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
						title={formatDateTime(row.original.createdAt)}
					>
						{formatRelativeTime(row.original.createdAt)}
					</span>
				),
			},
		],
		[verifyingId],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "domains-failed",
				label: "Show failed domains",
				icon: "alert-circle",
				onSelect: () => void setStatus("failed"),
			},
			{
				id: "domains-suspended",
				label: "Show suspended domains",
				icon: "slash",
				onSelect: () => void setStatus("suspended"),
			},
			{
				id: "domains-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, setStatus],
	);
	useRegisterCommandActions("domains", "Domains", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Domains"
				meta={
					data ? (
						<CountChip>
							{(data.total ?? 0).toLocaleString()}{" "}
							{isFiltered ? "matching" : "total"}
						</CountChip>
					) : null
				}
				description="Platform-wide domain investigation. Day-to-day domain work belongs on the organization hub."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload domains from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Search domain…"
					ariaLabel="Search domains"
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={(values) => void setStatus(values[0] ?? null)}
				/>
			</Toolbar>

			{suspendTarget ? (
				<ActionDrawer
					open
					title={`Suspend ${suspendTarget.domain}?`}
					description="Sending from this domain will be blocked until reactivated."
					confirmLabel="Suspend domain"
					destructive
					onClose={() => setSuspendTarget(null)}
					onConfirm={async () => {
						try {
							await adminPatch(`/domains/${suspendTarget.id}/status`, {
								status: "suspended",
								reason: "Suspended by platform admin",
							});
							toast.success("Domain suspended");
							setSuspendTarget(null);
							void mutate();
						} catch {
							toast.error("Failed to suspend domain");
						}
					}}
				/>
			) : null}

			{blockTarget ? (
				<ActionDrawer
					open
					title={`Block sending from ${blockTarget.domain}?`}
					description="Every send from this domain (API, SMTP, campaigns, automations) is rejected with your message until you unblock it. DNS re-verification does not lift the block."
					confirmLabel="Block sending"
					destructive
					onClose={() => {
						setBlockTarget(null);
						setBlockMessage("");
					}}
					onConfirm={async () => {
						const message = blockMessage.trim();
						if (!message) {
							toast.error("Add a message for the customer");
							return;
						}
						try {
							await adminPost(`/domains/${blockTarget.id}/block`, { message });
							toast.success(`Sending blocked for ${blockTarget.domain}`);
							setBlockTarget(null);
							setBlockMessage("");
							void mutate();
						} catch {
							toast.error("Failed to block domain");
						}
					}}
				>
					<textarea
						rows={3}
						maxLength={BLOCK_MESSAGE_MAX}
						value={blockMessage}
						aria-label="Message shown to the customer"
						onChange={(e) => setBlockMessage(e.target.value)}
						placeholder="Shown to the customer, e.g. Sending is paused while we review a phishing report. Contact support to appeal."
						className="block w-full resize-none rounded-xl border border-stroke-soft-200 bg-bg-white-0 p-3 text-[13px] text-text-strong-950 outline-none transition placeholder:text-text-soft-400 focus:border-stroke-strong-950 focus:ring-1 focus:ring-stroke-strong-950 dark:border-stroke-soft-100/40 dark:bg-black"
					/>
					<p className="text-[11px] text-text-soft-400 tabular-nums">
						{blockMessage.length}/{BLOCK_MESSAGE_MAX}
					</p>
				</ActionDrawer>
			) : null}

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load domains"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(d) => d.id}
					isLoading={isLoading}
					loadingRows={8}
					isRowActive={(d) =>
						d.id === suspendTarget?.id || d.id === blockTarget?.id
					}
					renderRowActions={(d) => (
						<OverflowActionsMenu
							actions={rowActions(d)}
							label={`Actions for ${d.domain}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "globe"}
							title={isFiltered ? "No domains found" : "No domains yet"}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Domains appear here as customers add them."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						data && data.total > data.items.length ? (
							<p className="px-4 py-2.5 text-[12px] text-text-sub-600">
								Showing the first {data.items.length.toLocaleString()} of{" "}
								{data.total.toLocaleString()}. Narrow the search to find more.
							</p>
						) : undefined
					}
				/>
			)}
		</PageContainer>
	);
}
