"use client";

import {
	SectionCard,
	SectionLink,
} from "@fe/console/components/kit/section-card";

import type { MetricTone } from "@fe/console/components/kit/stat-card";
import type { AbuseQueueResponse } from "@fe/console/lib/abuse";
import { adminGet } from "@fe/console/lib/admin-api";
import { formatNumber } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import dynamic from "next/dynamic";
import Link from "next/link";
import type { ReactElement } from "react";
import useSWR from "swr";
import type { OverviewAnalytics } from "./analytics-sections";
import { Delta } from "./delta";
import { type AnalyticsRange, formatRate, RANGE_LABEL } from "./format";
import { MetricTile, MetricTileGrid } from "./metric-tile";

const Sparkline = dynamic(
	() => import("./sparkline").then((m) => ({ default: m.Sparkline })),
	{ ssr: false },
);

export type CountPair = { current: number; previous: number };

export type OverviewMetrics = {
	range: AnalyticsRange;
	from: string;
	to: string;
	previousFrom: string;
	deliverability: {
		sent: CountPair;
		delivered: CountPair;
		bounced: CountPair;
		complained: CountPair;
		deferred: CountPair;
		failed: CountPair;
		deliveryRate: CountPair;
		bounceRate: CountPair;
		complaintRate: CountPair;
		deferralRate: CountPair;
		failureRate: CountPair;
		health: {
			failedInjectsLastHour: number;
			failedInjectsToday: number;
			outcomeUnknownPending: number;
			stuckPending: number;
		};
	};
	abuse: {
		flaggedOrgs: CountPair;
		flaggedOrgsTop: Array<{
			organizationId: string;
			name: string;
			sent: number;
			bounceRate: number;
			complaintRate: number;
		}>;
		highRiskOrgs: number;
		highRiskScanned: number;
		openSuspects: { users: number; organizations: number; total: number };
		autoPausedSenders: number;
		blockedDomains: number;
		suspendedOrgs: number;
		sendingPauses: CountPair;
	};
	growth: {
		signups: CountPair;
		newOrgs: CountPair;
		activation: { domainVerified: CountPair; firstSendWithin24h: CountPair };
		activeSenders: CountPair;
	};
	billing: {
		payingOrgs: number;
		planMix: {
			free: number;
			payg: number;
			individual: number;
			startup: number;
			enterprise: number;
		};
		creditsUsed: CountPair;
		prepaidCreditsPurchased: CountPair;
	};
};

/** Thresholds mirror the flagged-org rule (bounce > 5%, complaint > 0.1%). */
const BOUNCE_WARN = 0.03;
const BOUNCE_ERROR = 0.05;
const COMPLAINT_WARN = 0.0005;
const COMPLAINT_ERROR = 0.001;
const FAILURE_WARN = 0.02;
const FAILURE_ERROR = 0.05;
const DEFERRAL_WARN = 0.1;

function rateTone(value: number, warn: number, error: number): MetricTone {
	if (value > error) return "error";
	if (value >= warn) return "warning";
	return "default";
}

function toneText(tone: MetricTone): string {
	if (tone === "error") return "text-error-base";
	if (tone === "warning") return "text-warning-base";
	return "text-text-sub-600";
}

function vsPrevious(range: AnalyticsRange): string {
	return `vs previous ${RANGE_LABEL[range]}`;
}

/* ───────────────────────── Deliverability & health ───────────────────────── */

export function DeliverabilitySection({
	data,
}: {
	data: OverviewMetrics;
}): ReactElement {
	const d = data.deliverability;
	const h = d.health;

	return (
		<SectionCard
			title="Deliverability & health"
			description={vsPrevious(data.range)}
			action={<SectionLink href="/emails">All emails →</SectionLink>}
		>
			<MetricTileGrid className="grid-cols-2 md:grid-cols-3 xl:grid-cols-6">
				<MetricTile
					label="Sent"
					value={formatNumber(d.sent.current)}
					href="/emails"
					delta={
						<Delta
							current={d.sent.current}
							previous={d.sent.previous}
							kind="count"
							good="up"
						/>
					}
				/>
				<MetricTile
					label="Delivery rate"
					value={formatRate(d.deliveryRate.current)}
					href="/emails?status=delivered"
					hint={`${formatNumber(d.delivered.current)} delivered`}
					delta={
						<Delta
							current={d.deliveryRate.current}
							previous={d.deliveryRate.previous}
							kind="rate"
							good="up"
						/>
					}
				/>
				<MetricTile
					label="Bounce rate"
					value={formatRate(d.bounceRate.current)}
					tone={rateTone(d.bounceRate.current, BOUNCE_WARN, BOUNCE_ERROR)}
					href="/emails?status=bounced"
					hint={`${formatNumber(d.bounced.current)} bounced`}
					delta={
						<Delta
							current={d.bounceRate.current}
							previous={d.bounceRate.previous}
							kind="rate"
							good="down"
						/>
					}
				/>
				<MetricTile
					label="Complaint rate"
					value={formatRate(d.complaintRate.current)}
					tone={rateTone(
						d.complaintRate.current,
						COMPLAINT_WARN,
						COMPLAINT_ERROR,
					)}
					href="/emails?status=spam"
					hint={`${formatNumber(d.complained.current)} complaints`}
					delta={
						<Delta
							current={d.complaintRate.current}
							previous={d.complaintRate.previous}
							kind="rate"
							good="down"
						/>
					}
				/>
				<MetricTile
					label="Deferral rate"
					value={formatRate(d.deferralRate.current)}
					tone={d.deferralRate.current >= DEFERRAL_WARN ? "warning" : "default"}
					hint={`${formatNumber(d.deferred.current)} deferred`}
					delta={
						<Delta
							current={d.deferralRate.current}
							previous={d.deferralRate.previous}
							kind="rate"
							good="down"
						/>
					}
				/>
				<MetricTile
					label="Failure rate"
					value={formatRate(d.failureRate.current)}
					tone={rateTone(d.failureRate.current, FAILURE_WARN, FAILURE_ERROR)}
					href="/emails?status=failed"
					hint={`${formatNumber(d.failed.current)} failed`}
					delta={
						<Delta
							current={d.failureRate.current}
							previous={d.failureRate.previous}
							kind="rate"
							good="down"
						/>
					}
				/>
			</MetricTileGrid>

			<SubHeading title="Send pipeline" note="Live, not range-bound" />
			<MetricTileGrid className="grid-cols-2 lg:grid-cols-4">
				<MetricTile
					label="Failed injects · last hour"
					value={formatNumber(h.failedInjectsLastHour)}
					tone={h.failedInjectsLastHour > 0 ? "error" : "default"}
					href="/emails?status=failed"
					hint="MTA refused or unreachable"
				/>
				<MetricTile
					label="Failed injects · today"
					value={formatNumber(h.failedInjectsToday)}
					tone={h.failedInjectsToday > 0 ? "error" : "default"}
					href="/emails?status=failed"
					hint="Since 00:00 UTC"
				/>
				<MetricTile
					label="Outcome unknown"
					value={formatNumber(h.outcomeUnknownPending)}
					tone={h.outcomeUnknownPending > 0 ? "warning" : "default"}
					href="/emails?status=pending"
					hint="Pending, injection unconfirmed"
				/>
				<MetricTile
					label="Stuck pending"
					value={formatNumber(h.stuckPending)}
					tone={h.stuckPending > 0 ? "warning" : "default"}
					href="/emails?status=pending"
					hint="Pending > 15 min, no events"
				/>
			</MetricTileGrid>
		</SectionCard>
	);
}

function SubHeading({
	title,
	note,
}: {
	title: string;
	note?: string;
}): ReactElement {
	return (
		<div className="flex items-baseline gap-2 border-stroke-soft-100 border-b bg-bg-weak-50/60 px-4 py-2 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]">
			<h3 className="font-medium text-[12px] text-text-strong-950">{title}</h3>
			{note ? (
				<span className="text-[11px] text-text-soft-400">{note}</span>
			) : null}
		</div>
	);
}

/* ───────────────────────────── Abuse & risk ───────────────────────────── */

export function AbuseSection({
	data,
}: {
	data: OverviewMetrics;
}): ReactElement {
	const a = data.abuse;
	// Phishing/scam queue stats (counts only; limit 1 keeps the payload tiny).
	// Hidden if the endpoint is unavailable so the grid keeps its 8 tiles.
	const { data: queue } = useSWR<AbuseQueueResponse>(
		["/abuse/queue", "overview-stats"],
		() =>
			adminGet<AbuseQueueResponse>("/abuse/queue", {
				status: "open",
				limit: 1,
				offset: 0,
			}),
		{ shouldRetryOnError: false },
	);
	const q = queue?.stats;
	return (
		<SectionCard
			title="Abuse & risk"
			description={vsPrevious(data.range)}
			action={<SectionLink href="/abuse">Abuse queue</SectionLink>}
		>
			<MetricTileGrid className="grid-cols-2 md:grid-cols-4">
				<MetricTile
					label="Flagged orgs"
					value={formatNumber(a.flaggedOrgs.current)}
					tone={a.flaggedOrgs.current > 0 ? "warning" : "default"}
					hint="> 5% bounce or > 0.1% complaints"
					delta={
						<Delta
							current={a.flaggedOrgs.current}
							previous={a.flaggedOrgs.previous}
							kind="count"
							good="down"
						/>
					}
				/>
				<MetricTile
					label="High-risk orgs"
					value={formatNumber(a.highRiskOrgs)}
					tone={a.highRiskOrgs > 0 ? "warning" : "default"}
					href="/suspects"
					hint={`of ${formatNumber(a.highRiskScanned)} scanned`}
				/>
				<MetricTile
					label="Open suspects"
					value={formatNumber(a.openSuspects.total)}
					href="/suspects"
					hint={`${formatNumber(a.openSuspects.users)} users · ${formatNumber(a.openSuspects.organizations)} orgs`}
				/>
				<MetricTile
					label="Auto-paused senders"
					value={formatNumber(a.autoPausedSenders)}
					tone={a.autoPausedSenders > 0 ? "warning" : "default"}
					hint="Active reputation pause"
				/>
				<MetricTile
					label="Sending pauses"
					value={formatNumber(a.sendingPauses.current)}
					hint="Started in range"
					delta={
						<Delta
							current={a.sendingPauses.current}
							previous={a.sendingPauses.previous}
							kind="count"
							good="down"
						/>
					}
				/>
				<MetricTile
					label="Blocked domains"
					value={formatNumber(a.blockedDomains)}
					href="/domains"
					hint="Admin, Spamhaus or paused"
				/>
				<MetricTile
					label="Suspended orgs"
					value={formatNumber(a.suspendedOrgs)}
					href="/organizations?status=suspended"
				/>
				<MetricTile
					label="Open suspect orgs"
					value={formatNumber(a.openSuspects.organizations)}
					href="/organizations?status=suspect"
					hint="Not yet suspended"
				/>
				{q ? (
					<>
						<MetricTile
							label="Abuse queue"
							value={formatNumber(q.openOrgs)}
							tone={q.openOrgs > 0 ? "warning" : "default"}
							href="/abuse"
							hint="Orgs with open phishing events"
						/>
						<MetricTile
							label="Restricted for abuse"
							value={formatNumber(q.restrictedOrgs)}
							href="/abuse?status=restricted"
							hint="Sending paused, customer notified"
						/>
						<MetricTile
							label="Abuse events today"
							value={formatNumber(q.eventsToday)}
							href="/abuse?status=all"
							hint="Phishing / scam detections"
						/>
						<MetricTile
							label="Auto-restrictions today"
							value={formatNumber(q.autoRestrictionsToday)}
							tone={q.autoRestrictionsToday > 0 ? "warning" : "default"}
							href="/abuse?status=restricted"
							hint="Restricted without an admin"
						/>
					</>
				) : null}
			</MetricTileGrid>

			<SubHeading
				title="Most flagged organizations"
				note={`Furthest over a threshold · last ${RANGE_LABEL[data.range]}`}
			/>
			{a.flaggedOrgsTop.length === 0 ? (
				<p className="px-4 py-6 text-center text-[13px] text-text-sub-600">
					No organization is over the bounce or complaint threshold.
				</p>
			) : (
				<div className="overflow-x-auto">
					<table className="w-full min-w-[520px] text-left text-[13px]">
						<thead>
							<tr className="border-stroke-soft-100 border-b text-[11px] text-text-soft-400 uppercase tracking-wider dark:border-stroke-soft-100/40">
								<th className="px-4 py-2 font-medium">Organization</th>
								<th className="px-4 py-2 text-right font-medium">Sent</th>
								<th className="px-4 py-2 text-right font-medium">Bounce</th>
								<th className="px-4 py-2 text-right font-medium">Complaint</th>
							</tr>
						</thead>
						<tbody>
							{a.flaggedOrgsTop.map((org) => (
								<tr
									key={org.organizationId}
									className="border-stroke-soft-100 border-t first:border-t-0 dark:border-stroke-soft-100/40"
								>
									<td className="max-w-[260px] px-4 py-2.5">
										<Link
											href={`/organizations/${org.organizationId}`}
											className="block truncate font-medium text-text-strong-950 hover:underline"
										>
											{org.name || org.organizationId}
										</Link>
									</td>
									<td className="px-4 py-2.5 text-right text-text-sub-600 tabular-nums">
										{formatNumber(org.sent)}
									</td>
									<td
										className={cn(
											"px-4 py-2.5 text-right tabular-nums",
											toneText(
												rateTone(org.bounceRate, BOUNCE_WARN, BOUNCE_ERROR),
											),
										)}
									>
										{formatRate(org.bounceRate)}
									</td>
									<td
										className={cn(
											"px-4 py-2.5 text-right tabular-nums",
											toneText(
												rateTone(
													org.complaintRate,
													COMPLAINT_WARN,
													COMPLAINT_ERROR,
												),
											),
										)}
									>
										{formatRate(org.complaintRate)}
									</td>
								</tr>
							))}
						</tbody>
					</table>
				</div>
			)}
		</SectionCard>
	);
}

/* ────────────────────────── Growth & activation ────────────────────────── */

export function GrowthSection({
	data,
	analytics,
}: {
	data: OverviewMetrics;
	/** Daily buckets for sparklines; tiles render without them while loading. */
	analytics?: OverviewAnalytics;
}): ReactElement {
	const g = data.growth;
	const daily = analytics?.daily;
	const spark = (key: "users" | "organizations" | "domains", unit: string) =>
		daily ? (
			<div className="mt-2 h-10">
				<Sparkline
					unit={unit}
					data={daily.map((p) => ({ date: p.date, value: p[key] }))}
				/>
			</div>
		) : (
			<div className="mt-2 h-10" />
		);

	return (
		<SectionCard
			title="Growth & activation"
			description={vsPrevious(data.range)}
		>
			<MetricTileGrid className="grid-cols-2 md:grid-cols-3">
				<MetricTile
					label="Signups"
					value={formatNumber(g.signups.current)}
					href="/users"
					delta={
						<Delta
							current={g.signups.current}
							previous={g.signups.previous}
							kind="count"
							good="up"
						/>
					}
				>
					{spark("users", "users")}
				</MetricTile>
				<MetricTile
					label="New organizations"
					value={formatNumber(g.newOrgs.current)}
					href="/organizations"
					delta={
						<Delta
							current={g.newOrgs.current}
							previous={g.newOrgs.previous}
							kind="count"
							good="up"
						/>
					}
				>
					{spark("organizations", "orgs")}
				</MetricTile>
				{analytics ? (
					<MetricTile
						label="Domains added"
						value={formatNumber(analytics.totals.current.domains)}
						href="/domains"
						delta={
							<Delta
								current={analytics.totals.current.domains}
								previous={analytics.totals.previous.domains}
								kind="count"
								good="up"
							/>
						}
					>
						{spark("domains", "domains")}
					</MetricTile>
				) : (
					<MetricTile label="Domains added" value="–">
						{spark("domains", "domains")}
					</MetricTile>
				)}
				<MetricTile
					label="Verified a domain"
					value={formatRate(g.activation.domainVerified.current)}
					hint="of new orgs"
					delta={
						<Delta
							current={g.activation.domainVerified.current}
							previous={g.activation.domainVerified.previous}
							kind="rate"
							good="up"
						/>
					}
				/>
				<MetricTile
					label="First send within 24h"
					value={formatRate(g.activation.firstSendWithin24h.current)}
					hint="of new orgs"
					delta={
						<Delta
							current={g.activation.firstSendWithin24h.current}
							previous={g.activation.firstSendWithin24h.previous}
							kind="rate"
							good="up"
						/>
					}
				/>
				<MetricTile
					label="Active senders · 7d"
					value={formatNumber(g.activeSenders.current)}
					hint="vs the 7 days before"
					delta={
						<Delta
							current={g.activeSenders.current}
							previous={g.activeSenders.previous}
							kind="count"
							good="up"
						/>
					}
				/>
			</MetricTileGrid>
		</SectionCard>
	);
}

/* ───────────────────────────────── Billing ───────────────────────────────── */

const PLAN_ROWS: Array<{
	key: keyof OverviewMetrics["billing"]["planMix"];
	label: string;
	color: string;
	/** `/organizations?plan=` value; pay-as-you-go has no filter there. */
	filter?: string;
}> = [
	{
		key: "enterprise",
		label: "Enterprise",
		color: "var(--chart-delivered)",
		filter: "enterprise",
	},
	{
		key: "startup",
		label: "Growth",
		color: "var(--color-success-base)",
		filter: "startup",
	},
	{
		key: "individual",
		label: "Pro",
		color: "var(--color-information-base)",
		filter: "individual",
	},
	{ key: "payg", label: "Pay as you go", color: "var(--chart-axis)" },
	{ key: "free", label: "Free", color: "var(--chart-other)", filter: "free" },
];

export function BillingSection({
	data,
}: {
	data: OverviewMetrics;
}): ReactElement {
	const b = data.billing;
	const totalOrgs = PLAN_ROWS.reduce((sum, row) => sum + b.planMix[row.key], 0);

	return (
		<SectionCard
			title="Billing"
			description={vsPrevious(data.range)}
			action={<SectionLink href="/credits">Credits →</SectionLink>}
		>
			<MetricTileGrid className="grid-cols-1 sm:grid-cols-3">
				<MetricTile
					label="Paying orgs"
					value={formatNumber(b.payingOrgs)}
					hint="Active paid subscription"
				/>
				<MetricTile
					label="Credits used"
					value={formatNumber(b.creditsUsed.current)}
					delta={
						<Delta
							current={b.creditsUsed.current}
							previous={b.creditsUsed.previous}
							kind="count"
							good="up"
						/>
					}
				/>
				<MetricTile
					label="Prepaid credits bought"
					value={formatNumber(b.prepaidCreditsPurchased.current)}
					href="/credits"
					delta={
						<Delta
							current={b.prepaidCreditsPurchased.current}
							previous={b.prepaidCreditsPurchased.previous}
							kind="count"
							good="up"
						/>
					}
				/>
			</MetricTileGrid>

			<div className="space-y-3 p-4">
				<div className="flex items-baseline justify-between gap-2">
					<span className="font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
						Plan mix
					</span>
					<span className="text-[11px] text-text-soft-400">
						{formatNumber(totalOrgs)} organizations
					</span>
				</div>
				<div
					className="flex h-2.5 w-full gap-[2px] overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.04]"
					role="img"
					aria-label={PLAN_ROWS.map(
						(row) => `${row.label}: ${b.planMix[row.key]}`,
					).join(", ")}
				>
					{totalOrgs > 0
						? PLAN_ROWS.filter((row) => b.planMix[row.key] > 0).map((row) => (
								<span
									key={row.key}
									className="h-full min-w-[3px]"
									style={{
										width: `${(b.planMix[row.key] / totalOrgs) * 100}%`,
										background: row.color,
									}}
								/>
							))
						: null}
				</div>
				<ul className="grid gap-x-4 gap-y-0.5 sm:grid-cols-2 lg:grid-cols-5">
					{PLAN_ROWS.map((row) => {
						const value = b.planMix[row.key];
						const content = (
							<>
								<span
									className="h-2 w-2 shrink-0 rounded-[2px]"
									style={{ background: row.color }}
								/>
								<span className="flex-1 truncate text-text-sub-600">
									{row.label}
								</span>
								<span className="text-text-strong-950 tabular-nums">
									{formatNumber(value)}
								</span>
								<span className="w-11 text-right text-[11px] text-text-soft-400 tabular-nums">
									{totalOrgs > 0 ? formatRate(value / totalOrgs) : "–"}
								</span>
							</>
						);
						const cls =
							"-mx-2 flex items-center gap-2 rounded-lg px-2 py-1.5 text-[13px]";
						return (
							<li key={row.key}>
								{row.filter ? (
									<Link
										href={`/organizations?plan=${row.filter}`}
										className={cn(
											cls,
											"transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.03]",
										)}
									>
										{content}
									</Link>
								) : (
									<div className={cls}>{content}</div>
								)}
							</li>
						);
					})}
				</ul>
			</div>
		</SectionCard>
	);
}
