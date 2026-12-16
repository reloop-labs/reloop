"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DataTable } from "@fe/console/components/kit/data-table";
import { OrgSearchPicker } from "@fe/console/components/kit/org-search-picker";
import {
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import { MetricStat } from "@fe/console/components/kit/stat-card";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { RefreshButton } from "@fe/console/components/kit/toolbar";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import {
	ActionKbd,
	actionKbdOnSolidClassName,
} from "@fe/console/components/shell/keyboard-shortcuts-reveal";
import { adminGet, adminPost } from "@fe/console/lib/admin-api";
import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
} from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import * as FancyButton from "@reloop/ui/fancy-button";
import { Icon } from "@reloop/ui/icon";
import * as Input from "@reloop/ui/input";
import { Skeleton } from "@reloop/ui/skeleton";
import type { ColumnDef } from "@tanstack/react-table";
import Link from "next/link";
import { useRouter } from "next/navigation";
import { parseAsString, useQueryState } from "nuqs";
import { type ReactElement, useCallback, useMemo, useState } from "react";
import { useHotkeys } from "react-hotkeys-hook";
import { toast } from "sonner";
import useSWR from "swr";

type LedgerEntry = {
	id: string;
	entryType: string;
	delta: number;
	balanceAfter: number;
	reason: string | null;
	createdAt: string;
};

type CreditsDetail = {
	balance: {
		organizationId: string;
		organizationName: string;
		creditsUsed: number;
		creditsRemaining: number;
		monthlyCredits: number;
		status: string;
		currentPeriodStart: string;
		currentPeriodEnd: string;
	} | null;
	ledger: LedgerEntry[];
};

const ledgerColumns: ColumnDef<LedgerEntry, unknown>[] = [
	{
		id: "when",
		header: "When",
		meta: { width: "130px", skeleton: "h-4 w-16" },
		cell: ({ row }) => (
			<span
				className="text-[12px] text-text-sub-600 tabular-nums"
				title={formatDateTime(row.original.createdAt)}
			>
				{formatRelativeTime(row.original.createdAt)}
			</span>
		),
	},
	{
		id: "type",
		header: "Type",
		meta: { width: "minmax(130px,0.8fr)", skeleton: "h-5 w-20 rounded-md" },
		cell: ({ row }) => (
			<code className="rounded-md bg-bg-weak-50 px-1.5 py-0.5 font-mono text-[11px] text-text-strong-950 dark:bg-white/[0.06]">
				{row.original.entryType}
			</code>
		),
	},
	{
		id: "delta",
		header: "Delta",
		meta: { width: "110px", skeleton: "h-4 w-12" },
		cell: ({ row }) => {
			const delta = row.original.delta;
			return (
				<span
					className={cn(
						"font-medium tabular-nums",
						delta > 0 && "text-success-base",
						delta < 0 && "text-error-base",
						delta === 0 && "text-text-strong-950",
					)}
				>
					{delta > 0 ? `+${delta}` : delta}
				</span>
			);
		},
	},
	{
		id: "balance",
		header: "Balance after",
		meta: { width: "130px", skeleton: "h-4 w-16" },
		cell: ({ row }) => (
			<span className="text-text-strong-950 tabular-nums">
				{formatNumber(row.original.balanceAfter)}
			</span>
		),
	},
	{
		id: "reason",
		header: "Reason",
		meta: { width: "minmax(200px,2fr)", skeleton: "h-4 w-40" },
		cell: ({ row }) => (
			<span
				className="block truncate text-text-sub-600"
				title={row.original.reason ?? undefined}
			>
				{row.original.reason || "-"}
			</span>
		),
	},
];

/** Plain "Organizations / Org / Ledger" trail above the title. */
function LedgerTrail({
	organizationId,
	organizationName,
}: {
	organizationId: string;
	organizationName: string | null;
}): ReactElement {
	return (
		<nav
			aria-label="Breadcrumb"
			className="flex min-w-0 items-center gap-1.5 text-[12px] text-text-sub-600"
		>
			<Link href="/organizations" className="hover:text-text-strong-950">
				Organizations
			</Link>
			<Icon
				name="chevron-right"
				className="h-3 w-3 shrink-0 text-text-soft-400"
			/>
			<Link
				href={`/organizations/${organizationId}`}
				className="truncate hover:text-text-strong-950"
			>
				{organizationName || "Organization"}
			</Link>
			<Icon
				name="chevron-right"
				className="h-3 w-3 shrink-0 text-text-soft-400"
			/>
			<span className="text-text-strong-950">Ledger</span>
		</nav>
	);
}

export default function CreditsPage(): ReactElement {
	const router = useRouter();
	const [organizationId, setOrganizationId] = useQueryState(
		"organizationId",
		parseAsString.withDefault(""),
	);
	const [topupOpen, setTopupOpen] = useState(false);
	const [amount, setAmount] = useState("1000");
	const [reason, setReason] = useState("");

	const { data, error, isLoading, mutate } = useSWR<CreditsDetail>(
		organizationId ? `/credits/${organizationId}` : null,
		() => adminGet<CreditsDetail>(`/credits/${organizationId}`),
	);

	const orgName = data?.balance?.organizationName ?? null;

	const openTopup = useCallback(() => {
		if (organizationId) setTopupOpen(true);
	}, [organizationId]);

	useHotkeys(
		"c",
		(e) => {
			e.preventDefault();
			openTopup();
		},
		{
			enabled: Boolean(organizationId),
			enableOnFormTags: false,
			preventDefault: true,
		},
	);

	const commandActions = useMemo<CommandAction[]>(
		() =>
			organizationId
				? [
						{
							id: "credits-topup",
							label: "Top up credits",
							icon: "plus",
							shortcut: { label: "C", keys: ["c"] },
							onSelect: openTopup,
						},
						{
							id: "credits-open-org",
							label: "Open organization hub",
							icon: "arrow-right",
							onSelect: () => router.push(`/organizations/${organizationId}`),
						},
						{
							id: "credits-clear-org",
							label: "Pick another organization",
							icon: "cross-circle",
							onSelect: () => {
								setTopupOpen(false);
								void setOrganizationId(null);
							},
						},
					]
				: [],
		[openTopup, organizationId, router, setOrganizationId],
	);
	useRegisterCommandActions("credits", "Credits", commandActions);

	return (
		<PageContainer>
			{organizationId ? (
				<LedgerTrail
					organizationId={organizationId}
					organizationName={orgName}
				/>
			) : null}

			<PageHeader
				className={organizationId ? "pt-0" : undefined}
				title="Credits ledger"
				description={
					organizationId
						? "Balances and top-ups for a single organization. From day to day, open the org hub. This page is the deep-link ledger."
						: "Utility view for balances and top-ups. Prefer the org hub for daily work; this page is the deep-link ledger."
				}
				actions={
					organizationId ? (
						<>
							<RefreshButton
								onRefresh={() => mutate()}
								description="Reload the balance and ledger."
							/>
							<Button.Root
								asChild
								variant="neutral"
								mode="stroke"
								size="small"
								className="rounded-xl"
							>
								<Link href={`/organizations/${organizationId}`}>Org hub</Link>
							</Button.Root>
							<FancyButton.Root
								type="button"
								variant="neutral"
								size="small"
								onClick={openTopup}
								className="gap-1.5 rounded-xl"
								aria-keyshortcuts="c"
							>
								<Icon name="plus" className="h-4 w-4" />
								Top up
								<ActionKbd className={actionKbdOnSolidClassName}>C</ActionKbd>
							</FancyButton.Root>
						</>
					) : null
				}
			/>

			{topupOpen && organizationId ? (
				<ActionDrawer
					open
					title="Top up credits"
					description={`Add credits to ${orgName || organizationId}. This is audit-logged.`}
					confirmLabel="Top up"
					onClose={() => setTopupOpen(false)}
					onConfirm={async () => {
						const parsed = Number(amount);
						if (!Number.isFinite(parsed) || parsed <= 0) {
							toast.error("Enter a positive amount");
							throw new Error("invalid");
						}
						await adminPost("/credits/topup", {
							organizationId,
							amount: parsed,
							reason: reason || "Manual top-up from admin",
						});
						toast.success(`Added ${parsed} credits`);
						setTopupOpen(false);
						void mutate();
					}}
				>
					<div className="grid gap-2 sm:grid-cols-2">
						<Input.Root size="small" className="rounded-xl">
							<Input.Wrapper>
								<Input.Input
									type="number"
									min={1}
									aria-label="Amount"
									value={amount}
									onChange={(e) => setAmount(e.target.value)}
									placeholder="Amount"
								/>
							</Input.Wrapper>
						</Input.Root>
						<Input.Root size="small" className="rounded-xl">
							<Input.Wrapper>
								<Input.Input
									aria-label="Reason"
									value={reason}
									onChange={(e) => setReason(e.target.value)}
									placeholder="Reason (optional)"
								/>
							</Input.Wrapper>
						</Input.Root>
					</div>
				</ActionDrawer>
			) : null}

			<div className="rounded-2xl border border-stroke-soft-100 bg-bg-white-0 p-4 dark:border-stroke-soft-100/40 dark:bg-black">
				<div className="mb-3 flex items-start justify-between gap-3">
					<div className="min-w-0">
						<p className="font-medium text-[13px] text-text-strong-950">
							{organizationId ? "Switch organization" : "Find organization"}
						</p>
						<p className="text-[12px] text-text-sub-600">
							Search by name or slug.
						</p>
					</div>
					{organizationId ? (
						<Button.Root
							variant="neutral"
							mode="ghost"
							size="xsmall"
							className="rounded-lg"
							onClick={() => {
								setTopupOpen(false);
								void setOrganizationId(null);
							}}
						>
							Clear
						</Button.Root>
					) : null}
				</div>
				<OrgSearchPicker
					swrKey="credits-org-search"
					onSelect={(org) => {
						setTopupOpen(false);
						void setOrganizationId(org.id);
					}}
				/>
			</div>

			{!organizationId ? (
				<div className="rounded-2xl border border-stroke-soft-200 border-dashed dark:border-stroke-soft-100/40">
					<EmptyState
						icon="invoice"
						title="No organization selected"
						description={
							<>
								Search above, or open an organization hub and use{" "}
								<span className="font-semibold">Ledger</span> /{" "}
								<span className="font-semibold">Top up credits</span>.
							</>
						}
						action={
							<Button.Root
								asChild
								variant="neutral"
								mode="stroke"
								size="small"
								className="rounded-xl"
							>
								<Link href="/organizations">Browse organizations</Link>
							</Button.Root>
						}
					/>
				</div>
			) : error && !data ? (
				<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Failed to load the ledger"
						description="The admin API did not respond. Check the organization ID and try again."
						onRetry={() => void mutate()}
					/>
				</div>
			) : (
				<>
					{isLoading ? (
						<div className="grid gap-4 rounded-2xl border border-stroke-soft-100 bg-bg-white-0 p-5 sm:grid-cols-2 lg:grid-cols-4 dark:border-stroke-soft-100/40 dark:bg-black">
							{["org", "remaining", "used", "monthly"].map((k) => (
								<div key={k} className="space-y-2">
									<Skeleton className="h-3 w-20" />
									<Skeleton className="h-6 w-24" />
								</div>
							))}
						</div>
					) : data?.balance ? (
						<div className="rounded-2xl border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black">
							<div className="grid gap-4 p-5 sm:grid-cols-2 lg:grid-cols-4">
								<MetricStat
									label="Organization"
									value={
										<Link
											href={`/organizations/${data.balance.organizationId}`}
											className="block truncate hover:underline"
										>
											{data.balance.organizationName}
										</Link>
									}
									hint={<StatusPill status={data.balance.status} />}
								/>
								<MetricStat
									label="Remaining"
									value={formatNumber(data.balance.creditsRemaining)}
									tone="success"
								/>
								<MetricStat
									label="Used"
									value={formatNumber(data.balance.creditsUsed)}
								/>
								<MetricStat
									label="Monthly allotment"
									value={formatNumber(data.balance.monthlyCredits)}
								/>
							</div>
							<div className="flex items-center gap-1.5 border-stroke-soft-100 border-t px-5 py-2.5 text-[12px] text-text-sub-600 dark:border-stroke-soft-100/40">
								<Icon
									name="calendar"
									className="h-3.5 w-3.5 text-text-soft-400"
								/>
								Period {formatDateTime(data.balance.currentPeriodStart)} →{" "}
								{formatDateTime(data.balance.currentPeriodEnd)}
							</div>
						</div>
					) : (
						<div className="rounded-2xl border border-stroke-soft-100 dark:border-stroke-soft-100/40">
							<EmptyState
								icon="invoice"
								title="No credits record yet"
								description="This organization has no credits balance. A top-up creates one."
							/>
						</div>
					)}

					<div className="space-y-2">
						<div>
							<h2 className="font-semibold text-[15px] text-text-strong-950">
								Ledger
							</h2>
							<p className="text-[12px] text-text-sub-600">
								Manual top-ups and usage entries
							</p>
						</div>
						<DataTable
							data={data?.ledger ?? []}
							columns={ledgerColumns}
							getRowId={(entry) => entry.id}
							isLoading={isLoading}
							loadingRows={5}
							minWidth={720}
							empty={
								<EmptyState
									icon="list"
									title="No ledger entries"
									description="Top-ups and usage adjustments appear here."
								/>
							}
						/>
					</div>
				</>
			)}
		</PageContainer>
	);
}
