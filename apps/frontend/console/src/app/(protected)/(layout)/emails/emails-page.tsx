"use client";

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
import { getAvatarGradient, getAvatarInitial } from "@fe/console/lib/avatar";
import {
	formatBytes,
	formatRecipients,
	formatRelativeTime,
} from "@fe/console/lib/format";
import { describeSince } from "@fe/console/lib/time-window";
import * as Avatar from "@reloop/ui/avatar";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { emailStatusTone } from "@reloop/ui/email-status";
import { Icon } from "@reloop/ui/icon";
import * as TabMenuHorizontal from "@reloop/ui/tab-menu-horizontal";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useMemo,
	useState,
} from "react";
import { toast } from "sonner";
import useSWR from "swr";

type EmailItem = {
	id: string;
	organizationId: string;
	organizationName: string | null;
	fromEmail: string;
	toEmails: string[] | unknown;
	subject: string;
	status: string;
	createdAt: string;
	sentAt: string | null;
	attachments?: Array<{
		id: string;
		filename: string;
		contentType: string;
		size: number;
		storagePath?: string;
	}>;
};

type EmailsResponse = { items: EmailItem[]; total: number };

/** An organization shown in its own tab and left out of "All emails". */
type SplitOrg = { id: string; name: string };

const ALL_TAB = "all";
const SPLIT_ORGS_KEY = "reloop-console:emails:split-orgs";
/** Matches the API's `excludeOrganizationId` limit. */
const MAX_SPLIT_ORGS = 20;

function readSplitOrgs(): SplitOrg[] {
	try {
		const parsed: unknown = JSON.parse(
			localStorage.getItem(SPLIT_ORGS_KEY) ?? "[]",
		);
		if (!Array.isArray(parsed)) return [];
		return parsed
			.filter(
				(o): o is SplitOrg =>
					typeof o?.id === "string" && typeof o?.name === "string",
			)
			.slice(0, MAX_SPLIT_ORGS);
	} catch {
		return [];
	}
}

function writeSplitOrgs(orgs: SplitOrg[]): void {
	try {
		localStorage.setItem(SPLIT_ORGS_KEY, JSON.stringify(orgs));
	} catch {
		// Storage blocked: the split lasts until reload.
	}
}

/**
 * High-volume senders moved to their own tab, per browser. Read after mount
 * so SSR markup matches; `loaded` gates the first fetch so "All emails"
 * never flashes the hidden orgs' rows.
 */
function useSplitOrgs(): {
	orgs: SplitOrg[];
	loaded: boolean;
	setOrgs: (orgs: SplitOrg[]) => void;
} {
	const [orgs, setState] = useState<SplitOrg[]>([]);
	const [loaded, setLoaded] = useState(false);
	useEffect(() => {
		setState(readSplitOrgs());
		setLoaded(true);
	}, []);
	const setOrgs = useCallback((next: SplitOrg[]) => {
		setState(next);
		writeSplitOrgs(next);
	}, []);
	return { orgs, loaded, setOrgs };
}

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const STATUS_OPTIONS = [
	{ label: "Bounced", value: "bounced" },
	{ label: "Failed", value: "failed" },
	{ label: "Spam", value: "spam" },
	{ label: "Sent", value: "sent" },
	{ label: "Delivered", value: "delivered" },
	{ label: "Pending", value: "pending" },
];

const STATUS_LABEL: Record<string, string> = {
	delivered: "Delivered",
	sent: "Sent",
	failed: "Failed",
	bounced: "Bounced",
	spam: "Spam",
	pending: "Pending",
	opened: "Opened",
	clicked: "Clicked",
};

function primaryRecipient(email: EmailItem): string {
	return Array.isArray(email.toEmails) && typeof email.toEmails[0] === "string"
		? email.toEmails[0]
		: formatRecipients(email.toEmails);
}

async function copy(text: string, message: string): Promise<void> {
	try {
		await navigator.clipboard.writeText(text);
		toast.success(message);
	} catch {
		toast.error("Failed to copy to clipboard");
	}
}

function AttachmentCell({
	attachments,
}: {
	attachments?: EmailItem["attachments"];
}): ReactElement {
	if (!attachments || attachments.length === 0) {
		return <span className="text-[13px] text-text-soft-400">-</span>;
	}

	const first = attachments[0];
	const label =
		attachments.length === 1
			? first?.filename || "1 file"
			: `${attachments.length} files`;
	const title = attachments
		.map((a) =>
			[a.filename, a.size != null ? formatBytes(a.size) : null]
				.filter(Boolean)
				.join(" · "),
		)
		.join("\n");

	return (
		<div
			className="flex min-w-0 items-center gap-1.5 text-text-sub-600"
			title={title}
		>
			<Icon
				name="paperclip"
				className="h-3.5 w-3.5 shrink-0 text-text-soft-400"
			/>
			<span className="truncate font-medium text-[13px]">{label}</span>
		</div>
	);
}

function HeaderLabel({
	icon,
	children,
}: {
	icon: string;
	children: string;
}): ReactElement {
	return (
		<span className="flex min-w-0 items-center gap-1">
			<Icon name={icon} className="h-3 w-3 shrink-0" />
			<span className="truncate">{children}</span>
		</span>
	);
}

const columns: ColumnDef<EmailItem, unknown>[] = [
	{
		id: "when",
		header: () => <HeaderLabel icon="clock">When</HeaderLabel>,
		meta: { width: "100px", skeleton: "h-4 w-16" },
		cell: ({ row }) => (
			<span
				className="whitespace-nowrap font-medium text-[13px] text-text-sub-600 tabular-nums"
				title={row.original.createdAt}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
	{
		id: "from",
		header: () => <HeaderLabel icon="send-2">From</HeaderLabel>,
		meta: { width: "minmax(0,1fr)", skeleton: "h-4 w-28" },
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
		header: () => <HeaderLabel icon="user">To</HeaderLabel>,
		meta: { width: "minmax(0,1.15fr)", skeleton: "h-4 w-32" },
		cell: ({ row }) => {
			const toLabel = formatRecipients(row.original.toEmails);
			const primaryTo = primaryRecipient(row.original);
			return (
				<div className="flex min-w-0 items-center gap-2">
					<Avatar.Root size="20" color="gray" className="shrink-0">
						<Avatar.Image asChild>
							<div
								className={cn(
									"flex h-full w-full items-center justify-center rounded-full font-semibold text-static-white text-xs uppercase tracking-wide shadow-sm",
									getAvatarGradient(primaryTo),
								)}
							>
								{getAvatarInitial(null, primaryTo)}
							</div>
						</Avatar.Image>
					</Avatar.Root>
					<span
						className="truncate font-medium text-[13px] text-text-strong-950"
						title={toLabel}
					>
						{toLabel}
					</span>
				</div>
			);
		},
	},
	{
		id: "subject",
		header: () => <HeaderLabel icon="file-text">Subject</HeaderLabel>,
		meta: { width: "minmax(0,1.5fr)", skeleton: "h-4 w-40" },
		cell: ({ row }) => {
			const subject = row.original.subject || "(no subject)";
			return (
				<span
					className="block truncate font-medium text-[13px] text-text-strong-950 underline decoration-dotted underline-offset-2 transition-colors group-hover/row:text-information-base"
					title={subject}
				>
					{subject}
				</span>
			);
		},
	},
	{
		id: "attachments",
		header: () => <HeaderLabel icon="paperclip">Attachments</HeaderLabel>,
		meta: { width: "minmax(96px,0.7fr)", skeleton: "h-4 w-10" },
		cell: ({ row }) => (
			<AttachmentCell attachments={row.original.attachments} />
		),
	},
	{
		id: "status",
		header: () => <HeaderLabel icon="check-circle">Status</HeaderLabel>,
		meta: { width: "110px", skeleton: "h-4 w-16" },
		cell: ({ row }) => {
			const status = row.original.status;
			const tone = emailStatusTone(status);
			return (
				<div
					className={cn(
						"flex items-center gap-1.5 font-medium text-[13px]",
						tone.text,
					)}
				>
					<Icon name={tone.icon} className="h-3.5 w-3.5 shrink-0" />
					<span className="truncate">
						{STATUS_LABEL[status.toLowerCase()] ?? status}
					</span>
				</div>
			);
		},
	},
	{
		id: "org",
		header: () => <HeaderLabel icon="layout-grid">Org</HeaderLabel>,
		meta: { width: "72px", skeleton: "h-4 w-12" },
		cell: ({ row }) => (
			<Link
				href={`/organizations/${row.original.organizationId}`}
				className="truncate font-medium text-[13px] text-text-sub-600 underline decoration-dotted underline-offset-2 transition-colors hover:text-text-strong-950"
			>
				Open hub
			</Link>
		),
	},
];

export default function EmailsPage(): ReactElement {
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
	const [userId, setUserId] = useQueryState(
		"userId",
		parseAsString.withDefault(""),
	);
	const [since, setSince] = useQueryState(
		"since",
		parseAsString.withDefault(""),
	);
	const [until, setUntil] = useQueryState(
		"until",
		parseAsString.withDefault(""),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const [tab, setTab] = useQueryState(
		"tab",
		parseAsString.withDefault(ALL_TAB),
	);
	const splitOrgs = useSplitOrgs();
	const activeOrg = splitOrgs.orgs.find((o) => o.id === tab) ?? null;
	// An org tab shows only that org; "All emails" leaves the split orgs out
	// unless the URL scopes it to one org.
	const scopedOrgId = activeOrg ? activeOrg.id : organizationId;
	const excludeOrgIds =
		activeOrg || organizationId
			? ""
			: splitOrgs.orgs.map((o) => o.id).join(",");

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<EmailsResponse>(
			splitOrgs.loaded
				? [
						"/emails",
						q,
						status,
						scopedOrgId,
						excludeOrgIds,
						userId,
						since,
						until,
						page,
						safeLimit,
					]
				: null,
			() =>
				adminGet<EmailsResponse>("/emails", {
					q: q || undefined,
					status: status || undefined,
					organizationId: scopedOrgId || undefined,
					excludeOrganizationId: excludeOrgIds || undefined,
					userId: userId || undefined,
					since: since || undefined,
					until: until || undefined,
					limit: safeLimit,
					offset,
				}),
			{ keepPreviousData: true },
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	// Time-zone dependent labels are computed after mount so SSR markup matches.
	const [rangeLabels, setRangeLabels] = useState<{
		since: string;
		until: string;
	}>({ since: "", until: "" });
	useEffect(() => {
		setRangeLabels({
			since: since ? describeSince(since) : "",
			until: until ? describeSince(until) : "",
		});
	}, [since, until]);

	// Name for the "Org:" chip; same key as the org hub so it is shared.
	const { data: scopedOrg } = useSWR<{ name: string }>(
		organizationId ? `/organizations/${organizationId}` : null,
		() => adminGet<{ name: string }>(`/organizations/${organizationId}`),
		{ revalidateOnFocus: false },
	);

	const isFiltered = Boolean(
		q || status || organizationId || userId || since || until,
	);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setStatus(null);
		void setOrganizationId(null);
		void setUserId(null);
		void setSince(null);
		void setUntil(null);
		void setPage(null);
	}, [
		setOrganizationId,
		setPage,
		setQ,
		setSince,
		setStatus,
		setUntil,
		setUserId,
	]);

	const selectTab = useCallback(
		(value: string) => {
			void setTab(value === ALL_TAB ? null : value);
			void setPage(null);
		},
		[setPage, setTab],
	);

	const splitOrg = useCallback(
		(email: EmailItem) => {
			const { orgs, setOrgs } = splitOrgs;
			if (orgs.some((o) => o.id === email.organizationId)) return;
			if (orgs.length >= MAX_SPLIT_ORGS) {
				toast.error(`At most ${MAX_SPLIT_ORGS} organizations can have a tab`);
				return;
			}
			const name = email.organizationName || email.organizationId;
			setOrgs([...orgs, { id: email.organizationId, name }]);
			if (organizationId === email.organizationId) void setOrganizationId(null);
			void setPage(null);
			toast.success(`${name} moved to its own tab`);
		},
		[organizationId, setOrganizationId, setPage, splitOrgs],
	);

	const mergeOrg = useCallback(
		(org: SplitOrg) => {
			splitOrgs.setOrgs(splitOrgs.orgs.filter((o) => o.id !== org.id));
			selectTab(ALL_TAB);
			toast.success(`${org.name} is back in All emails`);
		},
		[selectTab, splitOrgs],
	);

	const filterBy = useCallback(
		(setter: (v: string | null) => Promise<URLSearchParams>, value: string) => {
			void setter(value || null);
			void setPage(null);
		},
		[setPage],
	);

	const rowActions = useCallback(
		(email: EmailItem): OverflowAction[] => [
			{
				id: "view",
				label: "View details",
				icon: "info-outline",
				onSelect: () => router.push(`/emails/${email.id}`),
			},
			{
				id: "copy-id",
				label: "Copy email ID",
				icon: "copy",
				onSelect: () => void copy(email.id, "Email ID copied to clipboard"),
			},
			{
				id: "copy-recipient",
				label: "Copy recipient",
				icon: "copy",
				onSelect: () =>
					void copy(
						formatRecipients(email.toEmails),
						"Recipient copied to clipboard",
					),
			},
			{
				id: "copy-subject",
				label: "Copy subject",
				icon: "file-text",
				onSelect: () =>
					void copy(
						email.subject || "(no subject)",
						"Subject copied to clipboard",
					),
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
				disabled: activeOrg !== null || organizationId === email.organizationId,
				onSelect: () => filterBy(setOrganizationId, email.organizationId),
			},
			{
				id: "split-org",
				label: "Move org to its own tab",
				icon: "layers",
				disabled: activeOrg !== null,
				onSelect: () => splitOrg(email),
			},
		],
		[activeOrg, filterBy, organizationId, router, setOrganizationId, splitOrg],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "emails-failed",
				label: "Show failed emails",
				icon: "cross-circle",
				onSelect: () => filterBy(setStatus, "failed"),
			},
			{
				id: "emails-bounced",
				label: "Show bounced emails",
				icon: "alert-triangle",
				onSelect: () => filterBy(setStatus, "bounced"),
			},
			{
				id: "emails-pending",
				label: "Show pending emails",
				icon: "clock",
				onSelect: () => filterBy(setStatus, "pending"),
			},
			{
				id: "emails-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, filterBy, setStatus],
	);
	useRegisterCommandActions("emails", "Emails", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Emails"
				meta={
					data ? (
						<CountChip>
							{total.toLocaleString()} matching
							{status ? ` · ${status}` : ""}
						</CountChip>
					) : null
				}
				description="Every email sent across the platform. Received inbound mail is under Received."
			/>

			{splitOrgs.orgs.length > 0 ? (
				<TabMenuHorizontal.Root
					value={activeOrg ? activeOrg.id : ALL_TAB}
					onValueChange={selectTab}
				>
					<TabMenuHorizontal.List className="h-11 gap-5">
						<TabMenuHorizontal.Trigger
							value={ALL_TAB}
							className="font-medium text-sm"
						>
							All emails
						</TabMenuHorizontal.Trigger>
						{splitOrgs.orgs.map((org) => (
							<TabMenuHorizontal.Trigger
								key={org.id}
								value={org.id}
								className="font-medium text-sm"
							>
								{org.name}
							</TabMenuHorizontal.Trigger>
						))}
					</TabMenuHorizontal.List>
				</TabMenuHorizontal.Root>
			) : null}

			<Toolbar
				actions={
					<>
						{activeOrg ? (
							<Button.Root
								type="button"
								variant="neutral"
								mode="stroke"
								size="xsmall"
								onClick={() => mergeOrg(activeOrg)}
							>
								<Icon name="undo" className="size-3.5" />
								Back to All emails
							</Button.Root>
						) : null}
						<RefreshButton
							onRefresh={() => mutate()}
							description="Reload emails from the server."
						/>
					</>
				}
			>
				<ToolbarSearch
					placeholder="Search from / subject / to"
					ariaLabel="Search emails"
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={(values) =>
						filterBy(setStatus, values[0] ?? "")
					}
				/>
				{organizationId && !activeOrg ? (
					<ScopeChip
						label="Org"
						value={scopedOrg?.name ?? organizationId}
						mono={!scopedOrg?.name}
						href={`/organizations/${organizationId}`}
						onClear={() => filterBy(setOrganizationId, "")}
					/>
				) : null}
				{since ? (
					<ScopeChip
						label="Since"
						value={rangeLabels.since || "…"}
						mono={false}
						onClear={() => filterBy(setSince, "")}
					/>
				) : null}
				{until ? (
					<ScopeChip
						label="Until"
						value={rangeLabels.until || "…"}
						mono={false}
						onClear={() => filterBy(setUntil, "")}
					/>
				) : null}
				{userId ? (
					<ScopeChip
						label="User"
						value={userId}
						href={`/users/${userId}`}
						onClear={() => filterBy(setUserId, "")}
					/>
				) : null}
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load emails"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(email) => email.id}
					isLoading={isLoading || !splitOrgs.loaded}
					loadingRows={6}
					getRowHref={(email) => `/emails/${email.id}`}
					renderRowActions={(email) => (
						<OverflowActionsMenu
							actions={rowActions(email)}
							label={`Actions for ${email.subject || "email"}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "mail"}
							title={isFiltered ? "No emails found" : "Nothing here yet"}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Emails appear here as organizations send them."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="emails"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}
		</PageContainer>
	);
}
