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
import {
	adminErrorMessage,
	adminGet,
	adminPatch,
} from "@fe/console/lib/admin-api";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as Textarea from "@reloop/ui/textarea";
import type { ColumnDef } from "@tanstack/react-table";
import { parseAsInteger, parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { toast } from "sonner";
import useSWR from "swr";

type StartupStatus = "pending" | "approved" | "rejected" | "contacted";

type StartupItem = {
	id: string;
	email: string;
	fullName: string;
	company: string;
	website: string | null;
	role: string | null;
	monthlyVolume: string | null;
	useCase: string;
	status: StartupStatus;
	reviewedAt: string | null;
	reviewNote: string | null;
	createdAt: string;
	updatedAt: string;
};

type StartupsResponse = { items: StartupItem[]; total: number };

const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [20, 50, 100];

const STATUS_TONE: Record<StartupStatus, "gray" | "green" | "red" | "blue"> = {
	pending: "gray",
	approved: "green",
	rejected: "red",
	contacted: "blue",
};

const STATUS_OPTIONS = [
	{ label: "Pending", value: "pending" },
	{ label: "Approved", value: "approved" },
	{ label: "Contacted", value: "contacted" },
	{ label: "Rejected", value: "rejected" },
];

function websiteHref(website: string): string {
	return website.startsWith("http") ? website : `https://${website}`;
}

/** `onOpen` makes the applicant name a button so the review drawer is keyboard-reachable. */
function buildColumns(
	onOpen: (item: StartupItem) => void,
): ColumnDef<StartupItem, unknown>[] {
	return [
		{
			id: "applicant",
			header: "Applicant",
			meta: { width: "minmax(220px,1.4fr)", skeleton: "h-4 w-36" },
			cell: ({ row }) => (
				<div className="min-w-0">
					<button
						type="button"
						onClick={() => onOpen(row.original)}
						title={`Review ${row.original.fullName}`}
						className="block max-w-full truncate text-left font-medium text-text-strong-950 hover:underline"
					>
						{row.original.fullName}
					</button>
					<p className="truncate text-[12px] text-text-sub-600">
						{row.original.email}
					</p>
				</div>
			),
		},
		{
			id: "company",
			header: "Company",
			meta: { width: "minmax(180px,1.2fr)", skeleton: "h-4 w-28" },
			cell: ({ row }) => {
				const item = row.original;
				return (
					<div className="min-w-0">
						<p className="truncate text-text-strong-950">{item.company}</p>
						{item.website ? (
							<a
								href={websiteHref(item.website)}
								target="_blank"
								rel="noreferrer"
								className="inline-flex max-w-full items-center gap-1 truncate text-[12px] text-text-sub-600 hover:text-text-strong-950 hover:underline"
							>
								<span className="truncate">{item.website}</span>
								<Icon name="arrow-up-right" className="h-3 w-3 shrink-0" />
							</a>
						) : null}
					</div>
				);
			},
		},
		{
			id: "volume",
			header: "Volume",
			meta: { width: "minmax(110px,0.8fr)", skeleton: "h-4 w-16" },
			cell: ({ row }) => (
				<span className="text-[12px] text-text-sub-600">
					{row.original.monthlyVolume ?? "—"}
				</span>
			),
		},
		{
			id: "status",
			header: "Status",
			meta: { width: "110px", skeleton: "h-5 w-16 rounded-full" },
			cell: ({ row }) => (
				<StatusPill
					status={row.original.status}
					tone={STATUS_TONE[row.original.status]}
				/>
			),
		},
		{
			id: "applied",
			header: "Applied",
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
}

export default function StartupsPage(): ReactElement {
	const [q, setQ] = useQueryState("q", parseAsString.withDefault(""));
	const [status, setStatus] = useQueryState(
		"status",
		parseAsString.withDefault(""),
	);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limit] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);
	const [selected, setSelected] = useState<StartupItem | null>(null);
	const [reviewNote, setReviewNote] = useState("");
	const [saving, setSaving] = useState(false);

	const safeLimit = limit > 0 ? limit : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * safeLimit);

	const { data, error, isLoading, isValidating, mutate } =
		useSWR<StartupsResponse>(
			["/startup-applications", q, status, page, safeLimit],
			() =>
				adminGet<StartupsResponse>("/startup-applications", {
					q: q || undefined,
					status: status || undefined,
					limit: safeLimit,
					offset,
				}),
			{ keepPreviousData: true },
		);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / safeLimit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const isFiltered = Boolean(q || status);
	const clearFilters = useCallback(() => {
		void setQ(null);
		void setStatus(null);
		void setPage(null);
	}, [setPage, setQ, setStatus]);

	const showStatus = useCallback(
		(next: string | null) => {
			void setStatus(next);
			void setPage(null);
		},
		[setPage, setStatus],
	);

	const openReview = useCallback((item: StartupItem) => {
		setSelected(item);
		setReviewNote(item.reviewNote ?? "");
	}, []);
	const tableColumns = useMemo(() => buildColumns(openReview), [openReview]);

	const closeReview = useCallback(() => {
		setSelected(null);
		setReviewNote("");
	}, []);

	/** `note` is the note to save; quick actions resend the stored one unchanged. */
	const setReview = useCallback(
		async (target: StartupItem, next: StartupStatus, note: string) => {
			setSaving(true);
			try {
				await adminPatch(`/startup-applications/${target.id}`, {
					status: next,
					reviewNote: note.trim() || undefined,
				});
				toast.success(`Application ${next}`);
				setSelected(null);
				setReviewNote("");
				void mutate();
			} catch (err) {
				toast.error(adminErrorMessage(err));
			} finally {
				setSaving(false);
			}
		},
		[mutate],
	);

	const rowActions = useCallback(
		(item: StartupItem): OverflowAction[] => {
			const note = item.reviewNote ?? "";
			const actions: OverflowAction[] = [
				{
					id: "review",
					label: "Review application",
					icon: "eye-outline",
					onSelect: () => openReview(item),
				},
			];
			if (item.status !== "approved") {
				actions.push({
					id: "approve",
					label: "Approve",
					icon: "check-circle",
					disabled: saving,
					onSelect: () => void setReview(item, "approved", note),
				});
			}
			if (item.status !== "contacted") {
				actions.push({
					id: "contacted",
					label: "Mark contacted",
					icon: "mail",
					disabled: saving,
					onSelect: () => void setReview(item, "contacted", note),
				});
			}
			actions.push({
				id: "copy-email",
				label: "Copy email",
				icon: "copy",
				onSelect: () => {
					void navigator.clipboard
						.writeText(item.email)
						.then(() => toast.success("Email copied"))
						.catch(() => toast.error("Could not copy"));
				},
			});
			if (item.website) {
				const href = websiteHref(item.website);
				actions.push({
					id: "website",
					label: "Open website",
					icon: "external-link",
					onSelect: () => window.open(href, "_blank", "noopener,noreferrer"),
				});
			}
			if (item.status !== "rejected") {
				actions.push({
					id: "reject",
					label: "Reject",
					icon: "slash",
					isDanger: true,
					disabled: saving,
					onSelect: () => void setReview(item, "rejected", note),
				});
			}
			return actions;
		},
		[openReview, saving, setReview],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			{
				id: "startups-pending",
				label: "Show pending applications",
				icon: "hourglass",
				onSelect: () => showStatus("pending"),
			},
			{
				id: "startups-approved",
				label: "Show approved applications",
				icon: "check-circle",
				onSelect: () => showStatus("approved"),
			},
			{
				id: "startups-clear-filters",
				label: "Clear filters",
				icon: "cross-circle",
				onSelect: clearFilters,
			},
		],
		[clearFilters, showStatus],
	);
	useRegisterCommandActions("startups", "Startups", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Startups"
				meta={
					data ? <CountChip>{total.toLocaleString()} total</CountChip> : null
				}
				description="Review $1,000 credit applications from /startups. Approve, contact, or reject — no signup required from applicants."
			/>

			<Toolbar
				actions={
					<RefreshButton
						onRefresh={() => mutate()}
						description="Reload applications from the server."
					/>
				}
			>
				<ToolbarSearch
					placeholder="Search email, company, name…"
					ariaLabel="Search applications"
				/>
				<FilterChip
					title="Status"
					multiple={false}
					options={STATUS_OPTIONS}
					selectedValues={status ? [status] : []}
					onSelectedValuesChange={(values) => showStatus(values[0] ?? null)}
				/>
			</Toolbar>

			{error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load applications"
						description="The admin API did not respond. Check your session and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<DataTable
					data={data?.items ?? []}
					columns={tableColumns}
					getRowId={(item) => item.id}
					isLoading={isLoading}
					loadingRows={8}
					onRowSelect={openReview}
					isRowActive={(item) => item.id === selected?.id}
					renderRowActions={(item) => (
						<OverflowActionsMenu
							actions={rowActions(item)}
							label={`Actions for ${item.company}`}
						/>
					)}
					empty={
						<EmptyState
							icon={isFiltered ? "search" : "rocket"}
							title={
								isFiltered ? "No applications found" : "No applications yet"
							}
							description={
								isFiltered
									? "Try adjusting your search or filters."
									: "Applications from /startups land here for review."
							}
							onClearFilters={isFiltered ? clearFilters : undefined}
						/>
					}
					footer={
						<TableFooter
							total={total}
							isLoading={isLoading || isValidating}
							itemName="applications"
							defaultLimit={DEFAULT_LIMIT}
							pageSizeOptions={PAGE_SIZES}
						/>
					}
				/>
			)}

			<KitDrawer
				open={Boolean(selected)}
				onOpenChange={(open) => {
					if (!open && !saving) closeReview();
				}}
				title={selected?.company ?? "Application"}
				description={
					selected
						? `${selected.fullName} · ${selected.email}${selected.role ? ` · ${selected.role}` : ""}`
						: undefined
				}
				footer={
					selected ? (
						<>
							<Button.Root
								variant="neutral"
								mode="stroke"
								size="small"
								disabled={saving}
								onClick={() => void setReview(selected, "rejected", reviewNote)}
								className="rounded-xl"
							>
								Reject
							</Button.Root>
							<Button.Root
								variant="neutral"
								mode="stroke"
								size="small"
								disabled={saving}
								onClick={() =>
									void setReview(selected, "contacted", reviewNote)
								}
								className="rounded-xl"
							>
								Contacted
							</Button.Root>
							<Button.Root
								variant="neutral"
								mode="filled"
								size="small"
								disabled={saving}
								onClick={() => void setReview(selected, "approved", reviewNote)}
								className="rounded-xl"
							>
								Approve
							</Button.Root>
						</>
					) : null
				}
			>
				{selected ? (
					<div className="space-y-5">
						<dl className="grid grid-cols-2 gap-x-4 gap-y-3 text-[12px]">
							<div className="space-y-0.5">
								<dt className="text-text-soft-400">Status</dt>
								<dd>
									<StatusPill
										status={selected.status}
										tone={STATUS_TONE[selected.status]}
									/>
								</dd>
							</div>
							<div className="space-y-0.5">
								<dt className="text-text-soft-400">Monthly volume</dt>
								<dd className="font-medium text-text-strong-950">
									{selected.monthlyVolume ?? "—"}
								</dd>
							</div>
							<div className="space-y-0.5">
								<dt className="text-text-soft-400">Applied</dt>
								<dd
									className="font-medium text-text-strong-950"
									title={formatDateTime(selected.createdAt)}
								>
									{formatRelativeTime(selected.createdAt)}
								</dd>
							</div>
							<div className="min-w-0 space-y-0.5">
								<dt className="text-text-soft-400">Website</dt>
								<dd className="truncate font-medium text-text-strong-950">
									{selected.website ? (
										<a
											href={websiteHref(selected.website)}
											target="_blank"
											rel="noreferrer"
											className="hover:underline"
										>
											{selected.website}
										</a>
									) : (
										"—"
									)}
								</dd>
							</div>
						</dl>

						<div className="space-y-1.5">
							<p className="font-medium text-[12px] text-text-sub-600">
								Use case
							</p>
							<p className="whitespace-pre-wrap rounded-xl border border-stroke-soft-100 bg-bg-weak-50 p-4 text-[13px] text-text-strong-950 leading-relaxed dark:border-stroke-soft-100/40 dark:bg-white/[0.03]">
								{selected.useCase}
							</p>
						</div>

						<div className="space-y-1.5">
							<label
								htmlFor="startup-review-note"
								className="block font-medium text-[12px] text-text-sub-600"
							>
								Review note (optional)
							</label>
							<Textarea.Root
								simple
								id="startup-review-note"
								value={reviewNote}
								onChange={(e) => setReviewNote(e.target.value)}
								rows={3}
								placeholder="Internal note — e.g. approved, credits provisioned…"
							/>
						</div>
					</div>
				) : null}
			</KitDrawer>
		</PageContainer>
	);
}
