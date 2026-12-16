"use client";

import {
	PageContainer,
	PageHeader,
} from "@fe/console/components/kit/page-header";
import { ErrorState } from "@fe/console/components/kit/states";
import { RefreshButton } from "@fe/console/components/kit/toolbar";
import {
	AnalyticsSkeleton,
	DomainStatusCard,
	EmailVolumeCard,
	type OverviewAnalytics,
	RecentDomainsCard,
	TopSendersCard,
} from "@fe/console/components/overview/analytics-sections";
import {
	type AnalyticsRange,
	RANGE_LABEL,
	RANGES,
} from "@fe/console/components/overview/format";
import {
	AttentionCard,
	HomeCardsSkeleton,
	type Overview,
	PlatformTotalsCard,
	QuickActionsCard,
	RecentActivityCard,
} from "@fe/console/components/overview/home-cards";
import { MetricSectionSkeleton } from "@fe/console/components/overview/metric-tile";
import {
	AbuseSection,
	BillingSection,
	DeliverabilitySection,
	GrowthSection,
	type OverviewMetrics,
} from "@fe/console/components/overview/metrics-sections";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { CONSOLE_QUICK_ACTIONS } from "@fe/console/constants/quick-actions";
import { adminGet } from "@fe/console/lib/admin-api";
import {
	readQuickActionUsage,
	sortByUsage,
	trackQuickAction,
} from "@fe/console/lib/quick-action-usage";
import * as SegmentedControl from "@reloop/ui/segmented-control";
import { parseAsStringLiteral, useQueryState } from "nuqs";
import {
	type ReactElement,
	useCallback,
	useEffect,
	useMemo,
	useState,
} from "react";
import useSWR from "swr";

function isRange(value: string): value is AnalyticsRange {
	return (RANGES as readonly string[]).includes(value);
}

function RangeSwitcher({
	value,
	onChange,
}: {
	value: AnalyticsRange;
	onChange: (range: AnalyticsRange) => void;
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
				aria-label="Date range"
			>
				{RANGES.map((range) => (
					<SegmentedControl.Trigger
						key={range}
						value={range}
						className="cursor-pointer px-2.5 text-xs"
					>
						{RANGE_LABEL[range]}
					</SegmentedControl.Trigger>
				))}
			</SegmentedControl.List>
		</SegmentedControl.Root>
	);
}

function SectionError({
	title,
	onRetry,
}: {
	title: string;
	onRetry: () => void;
}): ReactElement {
	return (
		<div className="rounded-[18px] border border-stroke-soft-200 dark:border-stroke-soft-100/40">
			<ErrorState
				title={title}
				description="The admin API did not respond. Check your session and try again."
				onRetry={onRetry}
			/>
		</div>
	);
}

export default function OverviewPage(): ReactElement {
	const [usageTick, setUsageTick] = useState(0);
	const [range, setRange] = useQueryState(
		"range",
		parseAsStringLiteral(RANGES).withDefault("30d"),
	);
	const {
		data,
		error,
		mutate: mutateOverview,
	} = useSWR<Overview>(
		"/api/console/v1/overview",
		() => adminGet<Overview>("/overview"),
		{ refreshInterval: 30_000 },
	);
	const {
		data: analytics,
		error: analyticsError,
		mutate: mutateAnalytics,
	} = useSWR<OverviewAnalytics>(
		["/overview/analytics", range],
		() => adminGet<OverviewAnalytics>("/overview/analytics", { range }),
		{ refreshInterval: 60_000, keepPreviousData: true },
	);
	const {
		data: metrics,
		error: metricsError,
		mutate: mutateMetrics,
	} = useSWR<OverviewMetrics>(
		["/overview/metrics", range],
		() => adminGet<OverviewMetrics>("/overview/metrics", { range }),
		{ refreshInterval: 60_000, keepPreviousData: true },
	);

	// Usage lives in localStorage; read it after mount so SSR markup matches.
	useEffect(() => {
		setUsageTick((n) => n + 1);
	}, []);

	const rankedQuickActions = useMemo(() => {
		void usageTick;
		return sortByUsage(CONSOLE_QUICK_ACTIONS, readQuickActionUsage()).slice(
			0,
			6,
		);
	}, [usageTick]);

	const onQuickActionUse = useCallback((id: string) => {
		trackQuickAction(id);
		setUsageTick((n) => n + 1);
	}, []);

	const refreshAll = useCallback(
		() => Promise.all([mutateOverview(), mutateAnalytics(), mutateMetrics()]),
		[mutateAnalytics, mutateMetrics, mutateOverview],
	);

	const commandActions = useMemo<CommandAction[]>(
		() => [
			...RANGES.map((r) => ({
				id: `overview-range-${r}`,
				label: `Show last ${RANGE_LABEL[r]}`,
				icon: "calendar",
				onSelect: () => void setRange(r),
			})),
			{
				id: "overview-refresh",
				label: "Refresh overview",
				icon: "rotate-cw",
				onSelect: () => void refreshAll(),
			},
		],
		[refreshAll, setRange],
	);
	useRegisterCommandActions("overview", "Overview", commandActions);

	return (
		<PageContainer>
			<PageHeader
				title="Overview"
				description="Platform activity, growth, abuse and billing. Click any number to open its hub."
				actions={
					<>
						<RangeSwitcher value={range} onChange={(r) => void setRange(r)} />
						<RefreshButton
							onRefresh={refreshAll}
							description="Reload every overview card from the server."
						/>
					</>
				}
			/>

			{error && !data ? (
				<SectionError
					title="Failed to load overview"
					onRetry={() => void mutateOverview()}
				/>
			) : !data ? (
				<HomeCardsSkeleton />
			) : (
				<div className="grid gap-3 lg:grid-cols-[minmax(0,1.4fr)_minmax(0,1fr)]">
					<AttentionCard items={data.attention} />
					<QuickActionsCard
						actions={rankedQuickActions}
						onUse={onQuickActionUse}
					/>
					<div className="lg:col-span-2">
						<PlatformTotalsCard data={data} />
					</div>
				</div>
			)}

			{metricsError && !metrics ? (
				<SectionError
					title="Failed to load metrics"
					onRetry={() => void mutateMetrics()}
				/>
			) : !metrics ? (
				<MetricSectionSkeleton
					title="Deliverability & health"
					tiles={6}
					className="grid-cols-2 md:grid-cols-3 xl:grid-cols-6"
				/>
			) : (
				<DeliverabilitySection data={metrics} />
			)}

			{analyticsError && !analytics ? (
				<SectionError
					title="Failed to load analytics"
					onRetry={() => void mutateAnalytics()}
				/>
			) : !analytics ? (
				<AnalyticsSkeleton />
			) : (
				<EmailVolumeCard data={analytics} range={range} />
			)}

			{metricsError && !metrics ? null : !metrics ? (
				<div className="grid gap-3 xl:grid-cols-2">
					<MetricSectionSkeleton
						title="Abuse & risk"
						tiles={8}
						className="grid-cols-2 md:grid-cols-4"
					/>
					<MetricSectionSkeleton
						title="Growth & activation"
						tiles={6}
						className="grid-cols-2 md:grid-cols-3"
					/>
				</div>
			) : (
				<>
					<AbuseSection data={metrics} />
					<div className="grid gap-3 xl:grid-cols-2">
						<GrowthSection data={metrics} analytics={analytics} />
						<BillingSection data={metrics} />
					</div>
				</>
			)}

			{analytics ? (
				<>
					<div className="grid gap-3 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.6fr)]">
						<DomainStatusCard data={analytics} />
						<RecentDomainsCard data={analytics} />
					</div>
					<TopSendersCard data={analytics} range={range} />
				</>
			) : null}

			{data ? <RecentActivityCard rows={data.recentAudit} /> : null}
		</PageContainer>
	);
}
