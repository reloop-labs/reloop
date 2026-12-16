"use client";

import {
	HomeCardHeader,
	HomeCardShell,
	MetricStat,
	type MetricTone,
} from "@fe/console/components/kit/stat-card";
import { formatNumber } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { ReactElement, ReactNode } from "react";
import type { OrgDetail, TabId } from "../types";

type Metric = {
	label: string;
	value: ReactNode;
	hint?: ReactNode;
	tone?: MetricTone;
	/** Page link, or a hub tab to switch to. */
	href?: string;
	tab?: TabId;
};

const cellClass =
	"group/metric relative block p-4 text-left transition-colors hover:bg-bg-weak-50! dark:hover:bg-white/[0.04]!";

function MetricCell({
	metric,
	onNavigate,
}: {
	metric: Metric;
	onNavigate: (tab: TabId) => void;
}): ReactElement {
	const body = (
		<>
			<MetricStat
				label={metric.label}
				value={metric.value}
				hint={metric.hint}
				tone={metric.tone}
			/>
			{metric.href || metric.tab ? (
				<Icon
					name="arrow-up-right"
					className="absolute top-4 right-4 h-3.5 w-3.5 text-text-soft-400 opacity-0 transition-opacity group-hover/metric:opacity-100"
				/>
			) : null}
		</>
	);
	if (metric.href) {
		return (
			<Link href={metric.href} className={cellClass}>
				{body}
			</Link>
		);
	}
	if (metric.tab) {
		const tab = metric.tab;
		return (
			<button
				type="button"
				onClick={() => onNavigate(tab)}
				className={cn(cellClass, "w-full")}
			>
				{body}
			</button>
		);
	}
	return <div className="p-4">{body}</div>;
}

/** Headline numbers at the top of the Overview tab. */
export function OrgMetrics({
	data,
	onNavigate,
}: {
	data: OrgDetail;
	onNavigate: (tab: TabId) => void;
}): ReactElement {
	const today = data.emailStats.today;
	const metrics: Metric[] = [
		{
			label: "Credits left",
			value: formatNumber(data.credits?.creditsRemaining),
			hint: data.credits
				? `${formatNumber(data.credits.creditsUsed)} used · ${formatNumber(data.credits.monthlyCredits)} monthly${
						data.credits.prepaidCredits > 0
							? ` · + ${formatNumber(data.credits.prepaidCredits)} prepaid`
							: ""
					}`
				: "Not provisioned",
			href: `/credits?organizationId=${data.id}`,
		},
		{
			label: "Members",
			value: data.counts.members,
			tab: "members",
		},
		{
			label: "Domains",
			value: data.counts.domains,
			hint: `${data.domains.filter((d) => d.status === "active").length} active`,
			tone: data.domains.some((d) => d.status === "failed")
				? "error"
				: "default",
			tab: "domains",
		},
		{
			label: "Emails today",
			value: today.sent + today.delivered + today.failed + today.bounced,
			hint: `${today.failed} failed · ${today.bounced} bounced`,
			tone: today.failed > 0 || today.bounced > 0 ? "warning" : "default",
			tab: "emails",
		},
		{
			label: "API keys",
			value: data.counts.apiKeys,
			hint: `${data.apiKeys.filter((k) => k.enabled).length} enabled`,
			tab: "api-keys",
		},
		{ label: "Templates", value: data.counts.templates, tab: "templates" },
		{ label: "Webhooks", value: data.counts.webhooks, tab: "webhooks" },
		{
			label: "Support threads",
			value: data.counts.supportThreads,
			href: "/support",
		},
	];

	return (
		<HomeCardShell
			innerClassName="dark:bg-black"
			header={
				<HomeCardHeader>
					<span className="font-medium text-[13px] text-text-strong-950">
						At a glance
					</span>
				</HomeCardHeader>
			}
		>
			<div className="grid grid-cols-1 gap-px bg-stroke-soft-100 sm:grid-cols-2 xl:grid-cols-4 dark:bg-stroke-soft-100/40 [&>*]:bg-bg-white-0 dark:[&>*]:bg-black">
				{metrics.map((m) => (
					<MetricCell key={m.label} metric={m} onNavigate={onNavigate} />
				))}
			</div>
		</HomeCardShell>
	);
}
