"use client";

import { CountChip } from "@fe/console/components/kit/page-header";
import {
	SectionCard,
	SectionLink,
} from "@fe/console/components/kit/section-card";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { openCommandMenu } from "@fe/console/components/shell/top-bar";
import type { ConsoleQuickAction } from "@fe/console/constants/quick-actions";
import { isSystemActor, SYSTEM_ACTOR_LABEL } from "@fe/console/lib/audit-actor";
import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
	truncateId,
} from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import type { ReactElement } from "react";
import { MetricTile, MetricTileGrid } from "./metric-tile";

export type Overview = {
	users: number;
	organizations: { total: number; active: number; suspended: number };
	domains: {
		total: number;
		active: number;
		failed: number;
		suspended: number;
	};
	emails: { sentToday: number; bouncedToday: number; failedToday: number };
	credits: { totalRemaining: number };
	support: { openConversations: number; unreadMessages: number };
	attention: Array<{
		id: string;
		severity: "critical" | "warning" | "info";
		title: string;
		description: string;
		href: string;
		count: number;
	}>;
	recentAudit: Array<{
		id: string;
		actorUserId: string;
		actorEmail: string | null;
		actorName: string | null;
		action: string;
		resourceType: string;
		resourceId: string | null;
		organizationId: string | null;
		createdAt: string;
	}>;
};

type Severity = Overview["attention"][number]["severity"];

const SEVERITY: Record<
	Severity,
	{ icon: string; iconClass: string; label: string }
> = {
	critical: {
		icon: "alert-octagon",
		iconClass: "text-error-base",
		label: "Critical",
	},
	warning: {
		icon: "alert-triangle",
		iconClass: "text-warning-base",
		label: "Warning",
	},
	info: {
		icon: "info-outline",
		iconClass: "text-information-base",
		label: "Info",
	},
};

/** The `/overview` attention queue: links to the hub that clears each item. */
export function AttentionCard({
	items,
}: {
	items: Overview["attention"];
}): ReactElement {
	return (
		<SectionCard
			title="Needs attention"
			action={
				items.length > 0 ? (
					<CountChip>{items.length}</CountChip>
				) : (
					<span className="inline-flex items-center gap-1 text-[12px] text-success-base">
						<Icon name="check-circle" className="h-3.5 w-3.5" />
						All clear
					</span>
				)
			}
		>
			{items.length === 0 ? (
				<p className="px-4 py-6 text-center text-[13px] text-text-sub-600">
					No critical queues. Use ⌘K or a quick action when a ticket comes in.
				</p>
			) : (
				<ul className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
					{items.map((item) => {
						const severity = SEVERITY[item.severity];
						return (
							<li key={item.id}>
								<Link
									href={item.href}
									className="group flex items-center gap-3 px-4 py-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.03]"
								>
									<Icon
										name={severity.icon}
										aria-label={severity.label}
										className={cn("h-4 w-4 shrink-0", severity.iconClass)}
									/>
									<div className="min-w-0 flex-1">
										<div className="flex flex-wrap items-center gap-2">
											<p className="font-medium text-[13px] text-text-strong-950">
												{item.title}
											</p>
											<CountChip>{formatNumber(item.count)}</CountChip>
										</div>
										<p className="mt-0.5 text-[12px] text-text-sub-600">
											{item.description}
										</p>
									</div>
									<span className="inline-flex shrink-0 items-center gap-1 text-[12px] text-text-sub-600 transition-colors group-hover:text-text-strong-950">
										Investigate
										<Icon name="arrow-right" className="h-3.5 w-3.5" />
									</span>
								</Link>
							</li>
						);
					})}
				</ul>
			)}
		</SectionCard>
	);
}

/** Point-in-time platform counts from `/overview`. */
export function PlatformTotalsCard({ data }: { data: Overview }): ReactElement {
	const emailsTone =
		data.emails.failedToday > 0 || data.emails.bouncedToday > 0
			? "warning"
			: "default";
	return (
		<SectionCard title="Platform right now" description="Live totals">
			<MetricTileGrid className="grid-cols-2 lg:grid-cols-4">
				<MetricTile
					label="Users"
					value={formatNumber(data.users)}
					href="/users"
				/>
				<MetricTile
					label="Organizations"
					value={formatNumber(data.organizations.total)}
					hint={`${formatNumber(data.organizations.active)} active · ${formatNumber(data.organizations.suspended)} suspended`}
					href="/organizations"
				/>
				<MetricTile
					label="Emails today"
					value={formatNumber(data.emails.sentToday)}
					hint={`${formatNumber(data.emails.failedToday)} failed · ${formatNumber(data.emails.bouncedToday)} bounced`}
					tone={emailsTone}
					href="/emails"
				/>
				<MetricTile
					label="Support unread"
					value={formatNumber(data.support.unreadMessages)}
					hint={`${formatNumber(data.support.openConversations)} open threads`}
					tone={data.support.unreadMessages > 0 ? "warning" : "default"}
					href="/support"
				/>
			</MetricTileGrid>
		</SectionCard>
	);
}

/** Usage-ranked shortcuts; `onUse` records the click for ranking. */
export function QuickActionsCard({
	actions,
	onUse,
}: {
	actions: ConsoleQuickAction[];
	onUse: (id: string) => void;
}): ReactElement {
	const itemClass =
		"group flex items-center gap-3 rounded-xl px-3 py-2.5 text-left transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.03]";
	return (
		<SectionCard title="Quick actions" description="Ranked by your recent use">
			<ul className="grid gap-0.5 p-1.5 sm:grid-cols-2">
				{actions.map((action) => {
					const body = (
						<>
							<span className="flex h-8 w-8 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
								<Icon
									name={action.iconName}
									className="h-4 w-4 text-text-sub-600 group-hover:text-text-strong-950"
								/>
							</span>
							<span className="min-w-0">
								<span className="block truncate font-medium text-[13px] text-text-strong-950">
									{action.label}
								</span>
								{action.description ? (
									<span className="block truncate text-[12px] text-text-sub-600">
										{action.description}
									</span>
								) : null}
							</span>
						</>
					);
					return (
						<li key={action.id}>
							{action.isSearch ? (
								<button
									type="button"
									onClick={() => {
										onUse(action.id);
										openCommandMenu();
									}}
									className={cn(itemClass, "w-full")}
								>
									{body}
								</button>
							) : (
								<Link
									href={action.href}
									className={itemClass}
									onClick={() => onUse(action.id)}
								>
									{body}
								</Link>
							)}
						</li>
					);
				})}
			</ul>
		</SectionCard>
	);
}

function ResourceLabel({
	row,
}: {
	row: Overview["recentAudit"][number];
}): ReactElement {
	const text = `${row.resourceType}${row.resourceId ? ` · ${truncateId(row.resourceId)}` : ""}`;
	if (!row.organizationId) return <span className="truncate">{text}</span>;
	return (
		<Link
			href={`/organizations/${row.organizationId}`}
			className="inline-flex min-w-0 items-center gap-1.5 hover:underline"
		>
			<span className="truncate">{text}</span>
			<StatusPill status="org" tone="blue" />
		</Link>
	);
}

/** Latest admin audit entries from `/overview`. */
export function RecentActivityCard({
	rows,
}: {
	rows: Overview["recentAudit"];
}): ReactElement {
	return (
		<SectionCard
			title="Recent admin activity"
			action={<SectionLink href="/audit">Full audit log →</SectionLink>}
		>
			{rows.length === 0 ? (
				<p className="px-4 py-8 text-center text-[13px] text-text-sub-600">
					No admin actions recorded yet.
				</p>
			) : (
				<ul className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
					{rows.map((row) => (
						<li
							key={row.id}
							className="flex items-start gap-3 px-4 py-2.5 text-[13px]"
						>
							<div className="min-w-0 flex-1">
								<p className="truncate">
									<span className="font-medium text-text-strong-950">
										{row.action}
									</span>
									<span className="text-text-sub-600">
										{" "}
										by{" "}
										{isSystemActor(row.actorUserId)
											? SYSTEM_ACTOR_LABEL
											: (row.actorEmail ?? row.actorName ?? row.actorUserId)}
									</span>
								</p>
								<div className="mt-0.5 flex min-w-0 text-[12px] text-text-sub-600">
									<ResourceLabel row={row} />
								</div>
							</div>
							<span
								className="shrink-0 text-[12px] text-text-soft-400 tabular-nums"
								title={formatDateTime(row.createdAt)}
							>
								{formatRelativeTime(row.createdAt)}
							</span>
						</li>
					))}
				</ul>
			)}
		</SectionCard>
	);
}

/** Placeholder for the `/overview` cards while loading. */
export function HomeCardsSkeleton(): ReactElement {
	return (
		<div className="space-y-3">
			<Skeleton className="h-[148px] rounded-[18px]" />
			<Skeleton className="h-[132px] rounded-[18px]" />
		</div>
	);
}
