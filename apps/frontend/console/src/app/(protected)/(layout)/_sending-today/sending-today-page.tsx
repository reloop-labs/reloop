"use client";

import {
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import { EmptyState, ErrorState } from "@fe/console/components/kit/states";
import { TableFooter } from "@fe/console/components/kit/table-footer";
import {
	RefreshButton,
	Toolbar,
	ToolbarSearch,
} from "@fe/console/components/kit/toolbar";
import { useClampPage } from "@fe/console/components/kit/use-clamp-page";
import type { Overview } from "@fe/console/components/overview/home-cards";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { adminErrorMessage, adminGet } from "@fe/console/lib/admin-api";
import {
	rangeSince,
	SENDING_RANGE_LABEL,
	SENDING_RANGE_PHRASE,
	SENDING_RANGES,
	type SendingRange,
} from "@fe/console/lib/time-window";
import * as Button from "@reloop/ui/button";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import {
	parseAsInteger,
	parseAsString,
	parseAsStringLiteral,
	useQueryState,
} from "nuqs";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useMemo,
	useState,
} from "react";
import useSWR from "swr";
import { AttentionStrip } from "./attention-strip";
import { LatestEmails } from "./latest-emails";
import { OrgTable } from "./org-table";
import { SummaryStrip, SummaryStripSkeleton } from "./summary-strip";
import {
	ORG_SORTS,
	type OrgSendingResponse,
	type OrgSort,
	SORT_ORDERS,
} from "./types";
import { UpdatedAgo } from "./updated-ago";

const REFRESH_MS = 30_000;
const DEFAULT_LIMIT = 50;
const PAGE_SIZES = [25, 50, 100, 200];
const MAX_LIMIT = 200;

function isRange(value: string): value is SendingRange {
	return (SENDING_RANGES as readonly string[]).includes(value);
}

function RangeSwitcher({
	value,
	onChange,
}: {
	value: SendingRange;
	onChange: (range: SendingRange) => void;
}): ReactElement {
	return (
		<SegmentedControl.Root
			value={value}
			onValueChange={(next) => {
				if (isRange(next)) onChange(next);
			}}
		>
			<SegmentedControl.List
				className="h-9 w-auto rounded-xl"
				aria-label="Time period"
			>
				{SENDING_RANGES.map((range) => (
					<SegmentedControl.Trigger
						key={range}
						value={range}
						className="cursor-pointer whitespace-nowrap px-2.5 text-xs"
					>
						{SENDING_RANGE_LABEL[range]}
					</SegmentedControl.Trigger>
				))}
			</SegmentedControl.List>
		</SegmentedControl.Root>
	);
}

/**
 * Re-renders once a minute so rolling windows ("Last 24h") move forward and
 * "Today" rolls over at local midnight.
 */
function useMinuteClock(): number {
	const [now, setNow] = useState(() => Date.now());
	useEffect(() => {
		const timer = setInterval(() => setNow(Date.now()), 60_000);
		return () => clearInterval(timer);
	}, []);
	return now;
}

export default function SendingTodayPage(): ReactElement {
	const [range, setRange] = useQueryState(
		"range",
		parseAsStringLiteral(SENDING_RANGES).withDefault("today"),
	);
	const [sort, setSort] = useQueryState(
		"sort",
		parseAsStringLiteral(ORG_SORTS).withDefault("sent"),
	);
	const [order, setOrder] = useQueryState(
		"order",
		parseAsStringLiteral(SORT_ORDERS).withDefault("desc"),
	);
	const [q] = useQueryState("q", parseAsString.withDefault(""));
	const [openId, setOpenId] = useQueryState("open", parseAsString);
	const [page, setPage] = useQueryState("page", parseAsInteger.withDefault(1));
	const [limitParam] = useQueryState(
		"limit",
		parseAsInteger.withDefault(DEFAULT_LIMIT),
	);

	const limit =
		limitParam > 0 ? Math.min(limitParam, MAX_LIMIT) : DEFAULT_LIMIT;
	const offset = Math.max(0, (page - 1) * limit);

	const now = useMinuteClock();
	const since = useMemo(() => rangeSince(range, now), [range, now]);

	const {
		data,
		error,
		isLoading,
		isValidating,
		mutate: mutateOrgs,
	} = useSWR<OrgSendingResponse>(
		["/emails/by-organization", since, q, sort, order, limit, offset],
		() =>
			adminGet<OrgSendingResponse>("/emails/by-organization", {
				since,
				q: q || undefined,
				sort,
				order,
				limit,
				offset,
			}),
		{ refreshInterval: REFRESH_MS, keepPreviousData: true },
	);

	const { data: overview, mutate: mutateOverview } = useSWR<Overview>(
		"/api/console/v1/overview",
		() => adminGet<Overview>("/overview"),
		{ refreshInterval: REFRESH_MS },
	);

	const total = data?.total ?? 0;
	const totalPages = Math.max(1, Math.ceil(total / limit));
	useClampPage(totalPages, Boolean(data) && !isLoading && !isValidating);

	const refreshAll = useCallback(
		() => Promise.all([mutateOrgs(), mutateOverview()]),
		[mutateOrgs, mutateOverview],
	);

	const changeRange = useCallback(
		(next: SendingRange) => {
			void setRange(next === "today" ? null : next);
			void setPage(null);
			void setOpenId(null);
		},
		[setOpenId, setPage, setRange],
	);

	const onSort = useCallback(
		(next: OrgSort) => {
			const nextOrder =
				next === sort ? (order === "desc" ? "asc" : "desc") : "desc";
			const isDefault = next === "sent" && nextOrder === "desc";
			void setSort(isDefault ? null : next);
			void setOrder(nextOrder === "desc" ? null : nextOrder);
			void setPage(null);
		},
		[order, setOrder, setPage, setSort, sort],
	);

	const onToggle = useCallback(
		(orgId: string) => {
			void setOpenId(openId === orgId ? null : orgId);
		},
		[openId, setOpenId],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			...SENDING_RANGES.map((r) => ({
				id: `sending-range-${r}`,
				label: `Show sending: ${SENDING_RANGE_LABEL[r].toLowerCase()}`,
				icon: "calendar",
				onSelect: () => changeRange(r),
			})),
			{
				id: "sending-sort-bounced",
				label: "Sort organizations by bounces",
				icon: "alert-triangle",
				onSelect: () => {
					void setSort("bounced");
					void setOrder(null);
					void setPage(null);
				},
			},
			{
				id: "sending-refresh",
				label: "Refresh sending",
				icon: "rotate-cw",
				onSelect: () => void refreshAll(),
			},
		],
		[changeRange, refreshAll, setOrder, setPage, setSort],
	);
	useRegisterCommandActions("sending-today", "Sending today", commandActions);

	// "Updated 12s ago" counts from when the server computed the numbers
	// (a response can come from its 30s cache), not from when it arrived.
	const generatedAt = data ? Date.parse(data.generatedAt) : Number.NaN;
	const updatedAt = Number.isFinite(generatedAt) ? generatedAt : null;

	const totals = data?.totals;
	const nothingSent = totals != null && totals.sent === 0;
	const phrase = SENDING_RANGE_PHRASE[range];

	return (
		<PageContainer>
			<PageHeader
				title="Sending today"
				description={`Who sent email ${phrase}, busiest first. Click an organization to see its emails.`}
				actions={
					<>
						<UpdatedAgo
							updatedAt={updatedAt}
							failed={Boolean(error && data)}
							onRetry={() => void mutateOrgs()}
						/>
						<RangeSwitcher value={range} onChange={changeRange} />
						<RefreshButton
							onRefresh={refreshAll}
							description="Reload now. This page also refreshes every 30 seconds."
						/>
					</>
				}
			/>

			<AttentionStrip items={overview?.attention} />

			{error && !data ? (
				<div className="rounded-[18px] border border-stroke-soft-200 dark:border-stroke-soft-100/40">
					<ErrorState
						title="Couldn't load sending activity"
						description={adminErrorMessage(error)}
						onRetry={() => void mutateOrgs()}
					/>
				</div>
			) : nothingSent ? (
				<div className="rounded-[18px] border border-stroke-soft-200 dark:border-stroke-soft-100/40">
					<EmptyState
						icon="mail-send"
						title={`No emails sent ${phrase}`}
						description={
							range === "7d"
								? "Nobody has sent email in the last week. New sends show up here within 30 seconds."
								: "It's quiet so far. Try a longer period to see recent activity."
						}
						action={
							range !== "7d" ? (
								<Button.Root
									type="button"
									variant="neutral"
									mode="stroke"
									size="small"
									onClick={() => changeRange("7d")}
									className="rounded-xl"
								>
									Show the last 7 days
								</Button.Root>
							) : undefined
						}
					/>
				</div>
			) : (
				<>
					{totals ? (
						<SummaryStrip totals={totals} phrase={phrase} />
					) : (
						<SummaryStripSkeleton />
					)}

					<section aria-labelledby="by-org-heading" className="space-y-2.5">
						<Toolbar>
							<h2
								id="by-org-heading"
								className="mr-2 font-semibold text-[15px] text-text-strong-950"
							>
								By organization
							</h2>
							<ToolbarSearch
								placeholder="Find an organization"
								ariaLabel="Find an organization by name, slug or ID"
							/>
						</Toolbar>
						<OrgTable
							rows={data?.items ?? []}
							maxSent={data?.maxSent ?? 0}
							isLoading={isLoading}
							sort={sort}
							order={order}
							onSort={onSort}
							openId={openId}
							onToggle={onToggle}
							since={since}
							refreshInterval={REFRESH_MS}
							empty={
								<EmptyState
									icon="search"
									title="No organizations match"
									description={
										q
											? `Nobody matching “${q}” sent email ${phrase}.`
											: `No organizations sent email ${phrase}.`
									}
								/>
							}
							footer={
								total > limit ? (
									<TableFooter
										total={total}
										isLoading={isLoading || isValidating}
										itemName="organizations"
										defaultLimit={DEFAULT_LIMIT}
										pageSizeOptions={PAGE_SIZES}
									/>
								) : undefined
							}
						/>
					</section>
				</>
			)}

			{nothingSent ? null : (
				<LatestEmails since={since} refreshInterval={REFRESH_MS} />
			)}
		</PageContainer>
	);
}
