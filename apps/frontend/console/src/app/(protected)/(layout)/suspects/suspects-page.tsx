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
	type SuspectCategory,
	SuspectionDrawer,
	type SuspectSeverity,
} from "@fe/console/components/suspection-drawer";
import { adminGet } from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import type { ColumnDef } from "@tanstack/react-table";
import { Flame } from "lucide-react";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import {
	type ReactElement,
	type ReactNode,
	useCallback,
	useMemo,
	useState,
} from "react";
import useSWR from "swr";

type SuspectItem = {
	type: "user" | "organization";
	id: string;
	name: string;
	identifier: string;
	email?: string | null;
	slug?: string | null;
	isSuspect: boolean;
	suspectReason: string | null;
	suspectSeverity: SuspectSeverity | null;
	suspectCategory: SuspectCategory | null;
	suspectUpdatedAt: string | null;
	createdAt: string;
	associatedCount: number;
	associatedName?: string | null;
	isSuspended?: boolean;
};

type SuspectsResponse = {
	items: SuspectItem[];
	total: number;
	stats: {
		totalSuspects: number;
		usersCount: number;
		orgsCount: number;
		criticalCount: number;
		highCount: number;
	};
};

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const CATEGORY_ICON: Record<string, ReactNode> = {
	spam: <Flame className="size-3.5" />,
	fraud: <Icon name="shield-cross" className="size-3.5" />,
	phishing: <Icon name="alert-octagon" className="size-3.5" />,
	abuse: <Icon name="alert-triangle" className="size-3.5" />,
	other: <Icon name="info-outline" className="size-3.5" />,
};

const SEVERITY_TONE: Record<string, "red" | "orange" | "blue"> = {
	critical: "red",
	high: "orange",
	medium: "orange",
	low: "blue",
};

const TYPE_OPTIONS = [
	{ label: "Users", value: "user" },
	{ label: "Organizations", value: "organization" },
];

const SEVERITY_OPTIONS = [
	{ label: "Critical", value: "critical" },
	{ label: "High", value: "high" },
	{ label: "Medium", value: "medium" },
	{ label: "Low", value: "low" },
];

const CATEGORY_OPTIONS = [
	{ label: "Spamming", value: "spam" },
	{ label: "Scam / Fraud", value: "fraud" },
	{ label: "Phishing", value: "phishing" },
	{ label: "System Abuse", value: "abuse" },
	{ label: "Other", value: "other" },
];

/** Default (`active`) hides suspended/banned accounts; the chip widens it. */
const LIFECYCLE_OPTIONS = [
	{ label: "Suspended / banned only", value: "suspended" },
	{ label: "Active & suspended", value: "all" },
];

function hubHref(item: SuspectItem): string {
	return item.type === "user"
		? `/users/${item.id}`
		: `/organizations/${item.id}`;
}

const columns: ColumnDef<SuspectItem, unknown>[] = [
	{
		id: "entity",
		header: "Target",
		meta: { width: "minmax(260px,1.8fr)", skeleton: "h-4 w-44" },
		cell: ({ row }) => {
			const item = row.original;
			const resolvedEmail =
				item.email || (item.type === "user" ? item.identifier : null);
			return (
				<div className="flex min-w-0 items-center gap-3">
					<div className="flex size-8 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 text-text-sub-600 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
						<Icon
							name={item.type === "user" ? "user" : "modules"}
							className="size-4"
						/>
					</div>
					<div className="min-w-0">
						<div className="flex min-w-0 items-center gap-1.5">
							<Link
								href={hubHref(item)}
								className="truncate font-medium text-text-strong-950 hover:underline"
							>
								{item.name ||
									(item.type === "user" ? "Unnamed User" : "Unnamed Org")}
							</Link>
							<span className="shrink-0 rounded bg-bg-weak-50 px-1.5 py-px text-[10px] text-text-sub-600 uppercase tracking-wider dark:bg-white/[0.06]">
								{item.type === "user" ? "user" : "org"}
							</span>
							{item.isSuspended ? (
								<span className="shrink-0 rounded bg-error-base/10 px-1.5 py-px font-medium text-[10px] text-error-base">
									Suspended
								</span>
							) : null}
						</div>
						<p className="truncate font-mono text-[11px] text-text-sub-600">
							{resolvedEmail ?? item.identifier}
							{resolvedEmail && item.slug ? (
								<span className="text-text-soft-400"> ({item.slug})</span>
							) : null}
						</p>
					</div>
				</div>
			);
		},
	},
	{
		id: "category",
		header: "Category",
		meta: { width: "120px", skeleton: "h-4 w-16" },
		cell: ({ row }) => {
			const cat = row.original.suspectCategory;
			return (
				<span className="inline-flex items-center gap-1.5 font-medium text-[12px] text-text-strong-950 capitalize">
					<span className="text-warning-base">
						{(cat && CATEGORY_ICON[cat]) ?? CATEGORY_ICON.abuse}
					</span>
					{cat || "Spam"}
				</span>
			);
		},
	},
	{
		id: "severity",
		header: "Severity",
		meta: { width: "100px", skeleton: "h-5 w-14 rounded-full" },
		cell: ({ row }) => {
			const sev = row.original.suspectSeverity;
			return (
				<StatusPill
					status={sev || "high"}
					tone={sev ? (SEVERITY_TONE[sev] ?? "red") : "red"}
				/>
			);
		},
	},
	{
		id: "reason",
		header: "Reason / notes",
		meta: { width: "minmax(200px,1.4fr)", skeleton: "h-4 w-40" },
		cell: ({ row }) => (
			<p
				className="line-clamp-2 text-[12px] text-text-strong-950 leading-snug"
				title={row.original.suspectReason ?? undefined}
			>
				{row.original.suspectReason || (
					<span className="text-text-soft-400">(No reason specified)</span>
				)}
			</p>
		),
	},
	{
		id: "scope",
		header: "Scope",
		meta: { width: "100px", skeleton: "h-4 w-14" },
		cell: ({ row }) => (
			<span className="text-[12px] text-text-sub-600 tabular-nums">
				{row.original.type === "user"
					? `${row.original.associatedCount} org(s)`
					: `${row.original.associatedCount} member(s)`}
			</span>
		),
	},
	{
		id: "flagged",
		header: "Flagged",
		meta: { width: "100px", skeleton: "h-4 w-16" },
		cell: ({ row }) => {
			const at = row.original.suspectUpdatedAt ?? row.original.createdAt;
			return (
				<span
					className="text-[12px] text-text-sub-600 tabular-nums"
					title={formatDateTime(at)}
				>
					{formatRelativeTime(at)}
				</span>
			);
		},
	},
];

export default function SuspectsPage(): ReactElement {
	const router = useRouter();
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [type, setType] = useQueryState(
		"type",
		parseAsString.withDefault("all"),
	);
	const [severity, setSeverity] = useQueryState(
		"severity",
		parseAsString.withDefault("all"),
	);
	const [category, setCategory] = useQueryState(
		"category",
		parseAsString.withDefault("all"),
	);
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault("active"),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);

	const [activeDrawerItem, setActiveDrawerItem] = useState<SuspectItem | null>(
		null,
	);
	const [drawerOpen, setDrawerOpen] = useState(false);
	const [inspectEmailItem, setInspectEmailItem] = useState<SuspectItem | null>(
		null,
	);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<SuspectsResponse>(
			["/suspects", q, type, severity, category, status, page, safeLimit],
			() =>
				adminGet<SuspectsResponse>("/suspects", {
					q: q || undefined,
					type: type !== "all" ? type : undefined,
					severity: severity !== "all" ? severity : undefined,
					category: category !== "all" ? category : undefined,
					status: status !== "active" ? status : undefined,
					limit: safeLimit,
					offset,
				}),
			{ keepPreviousData: true },
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const isFiltered =
		Boolean(q) ||
		type !== "all" ||
		severity !== "all" ||
		category !== "all" ||
		status !== "active";

	const clearFilters = useCallback(() => {
		void setQ(null);
		void setType(null);
		void setSeverity(null);
		void setCategory(null);
		void setStatus(null);
		void setPage(null);
	}, [setCategory, setPage, setQ, setSeverity, setStatus, setType]);

	const bindChip = useCallback(
		(setter: (v: string | null) => Promise<URLSearchParams>) =>
			(values: string[]) => {
				void setter(values[0] ?? null);
				void setPage(null);
			},
		[setPage],
	);

	const openSuspection = useCallback((item: SuspectItem) => {
		setActiveDrawerItem(item);
		setDrawerOpen(true);
	}, []);

	const rowActions = useCallback(
		(item: SuspectItem): OverflowAction[] => [
			{
				id: "open",
				label: "Open hub",
				icon: "arrow-right",
				onSelect: () => router.push(hubHref(item)),
			},
			{
				id: "emails",
				label: "Inspect outbound emails",
				icon: "mail",
				onSelect: () => setInspectEmailItem(item),
			},
			{
				id: "suspection",
				label: "Edit suspection",
				icon: "shield",
				onSelect: () => openSuspection(item),
			},
		],
		[openSuspection, router],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "suspects-critical",
				label: "Show critical suspects",
				icon: "alert-octagon",
				onSelect: () => {
					void setSeverity("critical");
					void setPage(null);
				},
			},
			{
				id: "suspects-users",
				label: "Show suspect users only",
				icon: "user",
				onSelect: () => {
					void setType("user");
					void setPage(null);
				},
			},
			{
				id: "suspects-orgs",
				label: "Show suspect organizations only",
				icon: "modules",
				onSelect: () => {
					void setType("organization");
					void setPage(null);
				},
			},
			{
				id: "suspects-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, setPage, setSeverity, setType],
	);
	useRegisterCommandActions("suspects", "Suspects", commandActions);

	const stats = data?.stats;
	const metrics = useMemo<
		Array<{ label: string; value: number; hint: string; tone: MetricTone }>
	>(() => {
		const totalSuspects = stats?.totalSuspects ?? 0;
		const users = stats?.usersCount ?? 0;
		const orgs = stats?.orgsCount ?? 0;
		const critical = stats?.criticalCount ?? 0;
		const high = stats?.highCount ?? 0;
		return [
			{
				label: "Total suspects",
				value: totalSuspects,
				hint: "Active spam & fraud flags",
				tone: totalSuspects > 0 ? "warning" : "default",
			},
			{
				label: "Suspect users",
				value: users,
				hint: "Flagged user accounts",
				tone: users > 0 ? "error" : "default",
			},
			{
				label: "Suspect organizations",
				value: orgs,
				hint: "Flagged tenant accounts",
				tone: orgs > 0 ? "warning" : "default",
			},
			{
				label: "Critical & high risk",
				value: critical + high,
				hint: `${critical} critical, ${high} high`,
				tone: critical + high > 0 ? "error" : "default",
			},
		];
	}, [stats]);

	return (
		<PageContainer>
			<PageHeader
				title="Suspects"
				meta={
					stats ? (
						<CountChip>
							{stats.totalSuspects.toLocaleString()} in database
						</CountChip>
					) : null
				}
				description="Direct database flags for users and organizations suspected of spamming, scamming, phishing, or abuse. Suspended accounts are hidden unless you widen Lifecycle."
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
						description="Reload suspects and stats from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Search name, email, slug, reason…"
					ariaLabel="Search suspects"
				/>
				<FilterChip
					title="Type"
					multiple={false}
					options={TYPE_OPTIONS}
					selectedValues={type !== "all" ? [type] : []}
					onSelectedValuesChange={bindChip(setType)}
				/>
				<FilterChip
					title="Severity"
					multiple={false}
					options={SEVERITY_OPTIONS}
					selectedValues={severity !== "all" ? [severity] : []}
					onSelectedValuesChange={bindChip(setSeverity)}
				/>
				<FilterChip
					title="Category"
					multiple={false}
					options={CATEGORY_OPTIONS}
					selectedValues={category !== "all" ? [category] : []}
					onSelectedValuesChange={bindChip(setCategory)}
				/>
				<FilterChip
					title="Lifecycle"
					multiple={false}
					options={LIFECYCLE_OPTIONS}
					selectedValues={status !== "active" ? [status] : []}
					onSelectedValuesChange={bindChip(setStatus)}
				/>
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load suspects"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={columns}
					getRowId={(item) => `${item.type}-${item.id}`}
					isLoading={isLoading}
					loadingRows={8}
					minWidth={1000}
					getRowHref={hubHref}
					isRowActive={(item) =>
						(drawerOpen &&
							item.id === activeDrawerItem?.id &&
							item.type === activeDrawerItem?.type) ||
						(item.id === inspectEmailItem?.id &&
							item.type === inspectEmailItem?.type)
					}
					renderRowActions={(item) => (
						<OverflowActionsMenu
							actions={rowActions(item)}
							label={`Actions for ${item.name || item.identifier}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "shield-check"}
							title={
								isFiltered
									? "No suspects match filter"
									: "No suspected accounts in database"
							}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Accounts flagged from a user or organization hub show up here."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="suspects"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			{activeDrawerItem ? (
				<SuspectionDrawer
					open={drawerOpen}
					onOpenChange={setDrawerOpen}
					entityType={activeDrawerItem.type}
					entityId={activeDrawerItem.id}
					entityName={activeDrawerItem.name}
					entityIdentifier={activeDrawerItem.identifier}
					entityEmail={activeDrawerItem.email}
					entitySlug={activeDrawerItem.slug}
					initialIsSuspect={activeDrawerItem.isSuspect}
					initialReason={activeDrawerItem.suspectReason}
					initialSeverity={activeDrawerItem.suspectSeverity}
					initialCategory={activeDrawerItem.suspectCategory}
					associatedCount={activeDrawerItem.associatedCount}
					onSuccess={() => {
						void mutate();
					}}
				/>
			) : null}

			<SuspectEmailsDrawer
				open={Boolean(inspectEmailItem)}
				onOpenChange={(open) => {
					if (!open) setInspectEmailItem(null);
				}}
				item={inspectEmailItem}
			/>
		</PageContainer>
	);
}

type EmailPreviewItem = {
	id: string;
	organizationId: string;
	fromEmail: string;
	toEmails: string[] | unknown;
	subject: string;
	status: string;
	createdAt: string;
	sentAt: string | null;
};

type EmailsPreviewResponse = {
	items: EmailPreviewItem[];
	total: number;
};

function SuspectEmailsDrawer({
	open,
	onOpenChange,
	item,
}: {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	item: SuspectItem | null;
}): ReactElement | null {
	const shouldFetch = open && Boolean(item);
	const { data, isLoading } = useSWR<EmailsPreviewResponse>(
		shouldFetch ? ["/emails/suspect-preview", item?.type, item?.id] : null,
		() =>
			adminGet<EmailsPreviewResponse>("/emails", {
				organizationId: item?.type === "organization" ? item.id : undefined,
				userId: item?.type === "user" ? item.id : undefined,
				limit: 20,
				offset: 0,
			}),
	);

	if (!item) return null;

	const resolvedEmail =
		item.email || (item.type === "user" ? item.identifier : null);
	const hubUrl =
		item.type === "organization"
			? `/emails?organizationId=${item.id}`
			: `/emails?userId=${item.id}`;

	return (
		<KitDrawer
			open={open}
			onOpenChange={onOpenChange}
			className="max-w-2xl"
			title={`Outbound emails · ${item.name}`}
			description="Inspect recent email activity to identify spam or scam abuse."
			footer={
				<div className="flex w-full items-center justify-between gap-2">
					<Button.Root
						variant="neutral"
						mode="stroke"
						size="small"
						className="rounded-xl"
						onClick={() => onOpenChange(false)}
					>
						Close
					</Button.Root>
					<Button.Root
						asChild
						variant="neutral"
						mode="stroke"
						size="small"
						className="rounded-xl"
					>
						<Link href={hubUrl} target="_blank" rel="noreferrer">
							<Icon name="mail" className="size-3.5" />
							Open all {data?.total ?? ""} sends in Emails
							<Icon name="external-link" className="size-3 opacity-60" />
						</Link>
					</Button.Root>
				</div>
			}
		>
			<div className="space-y-4">
				<div className="rounded-2xl border border-stroke-soft-100 bg-bg-weak-50/50 p-4 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]">
					<div className="flex flex-wrap items-center justify-between gap-3">
						<div className="min-w-0">
							<div className="flex items-center gap-2">
								<span className="truncate font-medium text-[14px] text-text-strong-950">
									{item.name}
								</span>
								<span className="rounded bg-bg-white-0 px-1.5 py-px text-[10px] text-text-sub-600 uppercase tracking-wider ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
									{item.type}
								</span>
							</div>
							<p className="mt-1 flex min-w-0 items-center gap-1.5 text-text-sub-600">
								<Icon
									name="mail"
									className="size-3.5 shrink-0 text-text-soft-400"
								/>
								<span className="truncate font-mono text-[12px]">
									{resolvedEmail || "No direct email linked"}
								</span>
								{item.slug ? (
									<span className="shrink-0 font-mono text-[11px] text-text-soft-400">
										(slug: {item.slug})
									</span>
								) : null}
							</p>
						</div>
						<span className="inline-flex items-center gap-1 rounded-full bg-warning-base/10 px-2.5 py-0.5 font-medium text-[11px] text-warning-base capitalize">
							Flagged for {item.suspectCategory || "spam"}
						</span>
					</div>
				</div>

				<div className="space-y-2">
					<div className="flex items-center justify-between gap-2">
						<h4 className="font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
							Recent sends ({data?.total ?? (isLoading ? "…" : 0)})
						</h4>
						<Link
							href={hubUrl}
							target="_blank"
							rel="noreferrer"
							className="inline-flex items-center gap-1 text-[12px] text-text-sub-600 hover:text-text-strong-950 hover:underline"
						>
							Open in Emails
							<Icon name="external-link" className="size-3" />
						</Link>
					</div>

					{isLoading ? (
						<div className="divide-y divide-stroke-soft-100 overflow-hidden rounded-xl border border-stroke-soft-100 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40">
							{["a", "b", "c", "d"].map((k) => (
								<div key={k} className="space-y-2 p-3">
									<Skeleton className="h-3.5 w-48" />
									<Skeleton className="h-3 w-72 max-w-full" />
								</div>
							))}
						</div>
					) : !data?.items?.length ? (
						<div className="rounded-xl border border-stroke-soft-200 border-dashed dark:border-stroke-soft-100/40">
							<EmptyState
								icon="mail"
								title="No outbound emails"
								description="This account has not sent any emails through the platform yet."
							/>
						</div>
					) : (
						<div className="divide-y divide-stroke-soft-100 overflow-hidden rounded-xl border border-stroke-soft-100 dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40">
							{data.items.map((email) => {
								const recipients = Array.isArray(email.toEmails)
									? email.toEmails.join(", ")
									: String(email.toEmails || "");
								return (
									<Link
										key={email.id}
										href={`/emails/${email.id}`}
										className="flex items-start justify-between gap-3 p-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]"
									>
										<div className="min-w-0 flex-1">
											<div className="flex min-w-0 items-center gap-2">
												<p className="truncate font-medium text-[13px] text-text-strong-950">
													{email.subject || "(No subject)"}
												</p>
												<StatusPill status={email.status} />
											</div>
											<p className="mt-1 truncate text-[11px] text-text-sub-600">
												<span className="text-text-soft-400">To:</span>{" "}
												<span className="font-mono">{recipients}</span>
												{" · "}
												<span className="text-text-soft-400">From:</span>{" "}
												<span className="font-mono">{email.fromEmail}</span>
											</p>
										</div>
										<span
											className="shrink-0 text-[11px] text-text-sub-600 tabular-nums"
											title={formatDateTime(email.createdAt)}
										>
											{formatRelativeTime(email.createdAt)}
										</span>
									</Link>
								);
							})}
						</div>
					)}
				</div>
			</div>
		</KitDrawer>
	);
}
