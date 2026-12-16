"use client";

import { InboundDetailDrawer } from "@fe/console/components/inbound-detail-drawer";
import { AttachmentChips } from "@fe/console/components/kit/attachment-chips";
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
import { ScopeChip } from "@fe/console/components/kit/scope-chip";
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
import { adminGet } from "@fe/console/lib/admin-api";
import { formatRecipients, formatRelativeTime } from "@fe/console/lib/format";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type InboundAttachment = {
	id: string;
	filename: string;
	contentType: string;
	size: number;
	contentDisposition?: string | null;
	contentId?: string | null;
};

type InboundItem = {
	id: string;
	organizationId: string;
	organizationName: string | null;
	mailboxEmail: string | null;
	fromEmail: string;
	toEmails: string[] | unknown;
	subject: string | null;
	status: string;
	isSpam: boolean;
	spamScore: number | null;
	createdAt: string;
	attachments?: InboundAttachment[];
};

type InboundResponse = { items: InboundItem[]; total: number };

/** The list endpoint is read without paging: the latest N messages. */
const LIMIT = 50;

const STATUS_OPTIONS = [
	{ label: "Received", value: "received" },
	{ label: "Delivered", value: "delivered" },
	{ label: "Spam", value: "spam" },
	{ label: "Rejected", value: "rejected" },
	{ label: "Failed", value: "failed" },
	{ label: "Processing", value: "processing" },
];

async function copy(text: string, message: string): Promise<void> {
	try {
		await navigator.clipboard.writeText(text);
		toast.success(message);
	} catch {
		toast.error("Failed to copy to clipboard");
	}
}

export default function InboundPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault(""),
	);
	const [organizationId, setOrganizationId] = useQueryState(
		"organizationId",
		parseAsString.withDefault(""),
	);
	const [selectedEmailId, setSelectedEmailId] = useQueryState(
		"emailId",
		parseAsString.withDefault(""),
	);

	const { data, error, isLoading, mutate } = useSWR<InboundResponse>(
		["/inbound", q, status, organizationId],
		() =>
			adminGet<InboundResponse>("/inbound", {
				q: q || undefined,
				status: status || undefined,
				organizationId: organizationId || undefined,
				limit: LIMIT,
			}),
		{ keepPreviousData: true },
	);

	const items = data?.items ?? [];
	const total = data?.total ?? 0;
	const isFiltered = Boolean(q || status || organizationId);

	const clearFilters = useCallback(() => {
		void setQ(null);
		void setStatus(null);
		void setOrganizationId(null);
	}, [setOrganizationId, setQ, setStatus]);

	const open = useCallback(
		(id: string) => void setSelectedEmailId(id),
		[setSelectedEmailId],
	);

	const columns = useMemo<ColumnDef<InboundItem, unknown>[]>(
		() => [
			{
				id: "when",
				header: "When",
				meta: { width: "96px", skeleton: "h-4 w-14" },
				cell: ({ row }) => (
					<span
						className="whitespace-nowrap text-[13px] text-text-sub-600 tabular-nums"
						title={row.original.createdAt}
					>
						{formatRelativeTime(row.original.createdAt)}
					</span>
				),
			},
			{
				id: "from",
				header: "From",
				meta: { width: "minmax(160px,1fr)", skeleton: "h-4 w-28" },
				cell: ({ row }) => (
					<span
						className="block truncate font-medium text-[13px] text-text-strong-950"
						title={row.original.fromEmail}
					>
						{row.original.fromEmail}
					</span>
				),
			},
			{
				id: "to",
				header: "To",
				meta: { width: "minmax(140px,0.9fr)", skeleton: "h-4 w-28" },
				cell: ({ row }) => {
					const to = formatRecipients(row.original.toEmails);
					return (
						<span
							className="block truncate text-[13px] text-text-sub-600"
							title={to}
						>
							{to}
						</span>
					);
				},
			},
			{
				id: "subject",
				header: "Subject",
				meta: { width: "minmax(180px,1.4fr)", skeleton: "h-4 w-40" },
				cell: ({ row }) => {
					const subject = row.original.subject || "(no subject)";
					return (
						<button
							type="button"
							onClick={() => open(row.original.id)}
							title={subject}
							className="block max-w-full truncate text-left font-medium text-[13px] text-text-strong-950 underline decoration-dotted underline-offset-2 transition-colors hover:text-information-base"
						>
							{subject}
						</button>
					);
				},
			},
			{
				id: "attachments",
				header: "Attachments",
				meta: { width: "minmax(110px,0.8fr)", skeleton: "h-4 w-12" },
				cell: ({ row }) => (
					<AttachmentChips
						attachments={row.original.attachments}
						onAttachmentClick={() => open(row.original.id)}
					/>
				),
			},
			{
				id: "status",
				header: "Status",
				meta: { width: "130px", skeleton: "h-5 w-16 rounded-full" },
				cell: ({ row }) => (
					<div className="flex flex-wrap items-center gap-1.5">
						<StatusPill status={row.original.status} />
						{row.original.isSpam && row.original.status !== "spam" ? (
							<StatusPill status="spam" />
						) : null}
					</div>
				),
			},
			{
				id: "mailbox",
				header: "Mailbox",
				meta: { width: "minmax(130px,0.9fr)", skeleton: "h-4 w-24" },
				cell: ({ row }) => (
					<span
						className="block truncate text-[13px] text-text-sub-600"
						title={row.original.mailboxEmail ?? undefined}
					>
						{row.original.mailboxEmail || "-"}
					</span>
				),
			},
			{
				id: "org",
				header: "Org",
				meta: { width: "minmax(110px,0.8fr)", skeleton: "h-4 w-20" },
				cell: ({ row }) => (
					<Link
						href={`/organizations/${row.original.organizationId}`}
						className="block truncate font-medium text-[13px] text-text-sub-600 underline decoration-dotted underline-offset-2 transition-colors hover:text-text-strong-950"
					>
						{row.original.organizationName || "Open hub"}
					</Link>
				),
			},
		],
		[open],
	);

	const rowActions = useCallback(
		(email: InboundItem): OverflowAction[] => [
			{
				id: "details",
				label: "View details",
				icon: "info-outline",
				onSelect: () => open(email.id),
			},
			{
				id: "copy-id",
				label: "Copy email ID",
				icon: "copy",
				onSelect: () => void copy(email.id, "Email ID copied to clipboard"),
			},
			{
				id: "copy-sender",
				label: "Copy sender",
				icon: "copy",
				onSelect: () =>
					void copy(email.fromEmail, "Sender copied to clipboard"),
			},
			{
				id: "org-hub",
				label: "Open org hub",
				icon: "layout-grid",
				onSelect: () => router.push(`/organizations/${email.organizationId}`),
			},
			{
				id: "filter-org",
				label: "Only this org",
				icon: "search",
				disabled: organizationId === email.organizationId,
				onSelect: () => void setOrganizationId(email.organizationId),
			},
		],
		[open, organizationId, router, setOrganizationId],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "inbound-spam",
				label: "Show spam",
				icon: "alert-triangle",
				onSelect: () => void setStatus("spam"),
			},
			{
				id: "inbound-rejected",
				label: "Show rejected",
				icon: "slash",
				onSelect: () => void setStatus("rejected"),
			},
			{
				id: "inbound-failed",
				label: "Show failed",
				icon: "cross-circle",
				onSelect: () => void setStatus("failed"),
			},
			{
				id: "inbound-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, setStatus],
	);
	useRegisterCommandActions("inbound", "Received", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Received"
				meta={
					data ? (
						<CountChip>
							{total.toLocaleString()} matching
							{status ? ` · ${status}` : ""}
						</CountChip>
					) : null
				}
				description="Every inbound email accepted across the platform. Filter by org, mailbox, or spam status."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload received emails from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Search from / subject / mailbox"
					ariaLabel="Search received emails"
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={(values) => void setStatus(values[0] ?? null)}
				/>
				{organizationId ? (
					<ScopeChip
						label="Org"
						value={organizationId}
						href={`/organizations/${organizationId}`}
						onClear={() => void setOrganizationId(null)}
					/>
				) : null}
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load received emails"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={items}
					columns={columns}
					getRowId={(email) => email.id}
					isLoading={isLoading}
					loadingRows={8}
					minWidth={1100}
					onRowSelect={(email) => open(email.id)}
					isRowActive={(email) => email.id === selectedEmailId}
					renderRowActions={(email) => (
						<OverflowActionsMenu
							actions={rowActions(email)}
							label={`Actions for ${email.subject || "email"}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "mail-receive"}
							title={
								isFiltered ? "No received emails found" : "Nothing here yet"
							}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Inbound mail appears here as mailboxes receive it."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						total > items.length && items.length > 0 ? (
							<div className="px-4 py-2 text-label-xs text-text-sub-600 tabular-nums">
								Showing the latest {items.length.toLocaleString()} of{" "}
								{total.toLocaleString()}. Narrow the search to find older
								messages.
							</div>
						) : undefined
					}
				/>
			)}

			<InboundDetailDrawer
				emailId={selectedEmailId || null}
				open={Boolean(selectedEmailId)}
				onOpenChange={(next) =>
					void setSelectedEmailId(next ? selectedEmailId : null)
				}
			/>
		</PageContainer>
	);
}
