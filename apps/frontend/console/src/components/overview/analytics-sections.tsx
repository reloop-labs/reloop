"use client";

import {
	SectionCard,
	SectionLink,
} from "@fe/console/components/kit/section-card";

import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatNumber, formatRelativeTime } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Skeleton } from "@reloop/ui/skeleton";
import dynamic from "next/dynamic";
import Link from "next/link";
import type { ReactElement } from "react";
import { EMAIL_SERIES, type EmailVolumePoint } from "./email-volume-series";
import { type AnalyticsRange, formatRate, RANGE_LABEL, ratio } from "./format";

/** Recharts is heavy; load it after the first paint. */
const EmailVolumeChart = dynamic(
	() =>
		import("./email-volume-chart").then((m) => ({
			default: m.EmailVolumeChart,
		})),
	{
		ssr: false,
		loading: () => <Skeleton className="h-full w-full rounded-xl" />,
	},
);

type DomainStatus = "pending" | "verifying" | "active" | "suspended" | "failed";

type Totals = {
	emails: number;
	delivered: number;
	bounced: number;
	failed: number;
	users: number;
	organizations: number;
	domains: number;
};

export type OverviewAnalytics = {
	range: AnalyticsRange;
	from: string;
	to: string;
	totals: { current: Totals; previous: Totals };
	daily: Array<
		EmailVolumePoint & { users: number; organizations: number; domains: number }
	>;
	domainStatus: Record<DomainStatus, number>;
	recentDomains: Array<{
		id: string;
		domain: string;
		status: DomainStatus;
		organizationId: string;
		organizationName: string | null;
		createdAt: string;
	}>;
	topOrganizations: Array<{
		organizationId: string;
		organizationName: string | null;
		total: number;
		delivered: number;
		bounced: number;
		failed: number;
	}>;
};

export function EmailVolumeCard({
	data,
	range,
}: {
	data: OverviewAnalytics;
	range: AnalyticsRange;
}): ReactElement {
	const hasEmail = data.totals.current.emails > 0;
	return (
		<SectionCard
			title="Email volume"
			description={`Daily outcomes, all organizations · last ${RANGE_LABEL[range]} (UTC)`}
			action={
				<ul className="flex flex-wrap items-center gap-x-3 gap-y-1 text-[12px] text-text-sub-600">
					{EMAIL_SERIES.map((series) => (
						<li key={series.key} className="inline-flex items-center gap-1.5">
							<span
								className="h-2 w-2 rounded-[2px]"
								style={{ background: series.color }}
							/>
							{series.label}
						</li>
					))}
				</ul>
			}
		>
			<div className="h-[280px] px-2 pt-4 pb-2">
				{hasEmail ? (
					<EmailVolumeChart data={data.daily} />
				) : (
					<div className="flex h-full items-center justify-center text-[13px] text-text-sub-600">
						No emails sent in this period.
					</div>
				)}
			</div>
		</SectionCard>
	);
}

const DOMAIN_STATUS_ROWS: Array<{
	status: DomainStatus;
	label: string;
	color: string;
}> = [
	{ status: "active", label: "Active", color: "var(--chart-delivered)" },
	{ status: "pending", label: "Pending", color: "var(--chart-other)" },
	{ status: "verifying", label: "Verifying", color: "var(--chart-axis)" },
	{ status: "failed", label: "Failed", color: "var(--chart-failed)" },
	{ status: "suspended", label: "Suspended", color: "var(--chart-bounced)" },
];

export function DomainStatusCard({
	data,
}: {
	data: OverviewAnalytics;
}): ReactElement {
	const total = Object.values(data.domainStatus).reduce((a, b) => a + b, 0);
	return (
		<SectionCard
			title="Domain health"
			description={`${formatNumber(total)} domains`}
			action={<SectionLink href="/domains">All domains →</SectionLink>}
		>
			<div className="space-y-4 p-4">
				<div
					className="flex h-2.5 w-full gap-[2px] overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.04]"
					role="img"
					aria-label={DOMAIN_STATUS_ROWS.map(
						(row) => `${row.label}: ${data.domainStatus[row.status]}`,
					).join(", ")}
				>
					{total > 0
						? DOMAIN_STATUS_ROWS.filter(
								(row) => data.domainStatus[row.status] > 0,
							).map((row) => (
								<span
									key={row.status}
									className="h-full"
									style={{
										width: `${(data.domainStatus[row.status] / total) * 100}%`,
										background: row.color,
									}}
								/>
							))
						: null}
				</div>
				<ul className="space-y-0.5">
					{DOMAIN_STATUS_ROWS.map((row) => {
						const value = data.domainStatus[row.status];
						return (
							<li key={row.status}>
								<Link
									href={`/domains?status=${row.status}`}
									className="-mx-2 flex items-center gap-2.5 rounded-lg px-2 py-1.5 text-[13px] transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.03]"
								>
									<span
										className="h-2 w-2 shrink-0 rounded-[2px]"
										style={{ background: row.color }}
									/>
									<span className="flex-1 text-text-sub-600">{row.label}</span>
									<span className="text-text-strong-950 tabular-nums">
										{formatNumber(value)}
									</span>
									<span className="w-11 text-right text-[12px] text-text-soft-400 tabular-nums">
										{total > 0 ? formatRate(value / total) : "–"}
									</span>
								</Link>
							</li>
						);
					})}
				</ul>
			</div>
		</SectionCard>
	);
}

export function RecentDomainsCard({
	data,
}: {
	data: OverviewAnalytics;
}): ReactElement {
	return (
		<SectionCard
			title="Recently added domains"
			action={<SectionLink href="/domains">View all →</SectionLink>}
		>
			{data.recentDomains.length === 0 ? (
				<p className="px-4 py-8 text-center text-[13px] text-text-sub-600">
					No domains added yet.
				</p>
			) : (
				<ul className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
					{data.recentDomains.map((d) => (
						<li
							key={d.id}
							className="flex items-center gap-3 px-4 py-2.5 text-[13px]"
						>
							<div className="min-w-0 flex-1">
								<Link
									href={`/domains?q=${encodeURIComponent(d.domain)}`}
									className="block truncate font-medium text-text-strong-950 hover:underline"
								>
									{d.domain}
								</Link>
								<Link
									href={`/organizations/${d.organizationId}`}
									className="block truncate text-[12px] text-text-sub-600 hover:underline"
								>
									{d.organizationName ?? d.organizationId}
								</Link>
							</div>
							<StatusPill status={d.status} />
							<span className="w-16 shrink-0 text-right text-[12px] text-text-soft-400">
								{formatRelativeTime(d.createdAt)}
							</span>
						</li>
					))}
				</ul>
			)}
		</SectionCard>
	);
}

export function TopSendersCard({
	data,
	range,
}: {
	data: OverviewAnalytics;
	range: AnalyticsRange;
}): ReactElement {
	const max = Math.max(1, ...data.topOrganizations.map((o) => o.total));
	return (
		<SectionCard
			title="Top sending organizations"
			description={`By volume · last ${RANGE_LABEL[range]}`}
		>
			{data.topOrganizations.length === 0 ? (
				<p className="px-4 py-8 text-center text-[13px] text-text-sub-600">
					No sending activity in this period.
				</p>
			) : (
				<div className="overflow-x-auto">
					<table className="w-full min-w-[560px] text-left text-[13px]">
						<thead>
							<tr className="border-stroke-soft-100 border-b text-[11px] text-text-soft-400 uppercase tracking-wider dark:border-stroke-soft-100/40">
								<th className="px-4 py-2 font-medium">Organization</th>
								<th className="px-4 py-2 font-medium">Volume</th>
								<th className="px-4 py-2 text-right font-medium">Bounce</th>
								<th className="px-4 py-2 text-right font-medium">Failed</th>
							</tr>
						</thead>
						<tbody>
							{data.topOrganizations.map((org) => {
								const bounce = ratio(org.bounced, org.total);
								const fail = ratio(org.failed, org.total);
								return (
									<tr
										key={org.organizationId}
										className="border-stroke-soft-100 border-t first:border-t-0 dark:border-stroke-soft-100/40"
									>
										<td className="max-w-[220px] px-4 py-2.5">
											<Link
												href={`/organizations/${org.organizationId}`}
												className="block truncate font-medium text-text-strong-950 hover:underline"
											>
												{org.organizationName ?? org.organizationId}
											</Link>
										</td>
										<td className="px-4 py-2.5">
											<div className="flex items-center gap-3">
												<div className="h-1.5 w-full max-w-[160px] overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.06]">
													<div
														className="h-full rounded-full"
														style={{
															width: `${(org.total / max) * 100}%`,
															background: "var(--chart-delivered)",
														}}
													/>
												</div>
												<span className="shrink-0 tabular-nums">
													{formatNumber(org.total)}
												</span>
											</div>
										</td>
										<td
											className={cn(
												"px-4 py-2.5 text-right tabular-nums",
												bounce >= 0.05
													? "text-warning-base"
													: "text-text-sub-600",
											)}
										>
											{formatRate(bounce)}
										</td>
										<td
											className={cn(
												"px-4 py-2.5 text-right tabular-nums",
												fail >= 0.05 ? "text-error-base" : "text-text-sub-600",
											)}
										>
											{formatRate(fail)}
										</td>
									</tr>
								);
							})}
						</tbody>
					</table>
				</div>
			)}
		</SectionCard>
	);
}

/** Placeholder for the analytics block while `/overview/analytics` loads. */
export function AnalyticsSkeleton(): ReactElement {
	return (
		<div className="space-y-3">
			<Skeleton className="h-[340px] rounded-[18px]" />
			<div className="grid gap-3 lg:grid-cols-[minmax(0,1fr)_minmax(0,1.6fr)]">
				<Skeleton className="h-[260px] rounded-[18px]" />
				<Skeleton className="h-[260px] rounded-[18px]" />
			</div>
		</div>
	);
}
