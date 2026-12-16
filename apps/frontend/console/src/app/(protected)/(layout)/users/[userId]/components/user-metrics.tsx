"use client";

import {
	HomeCardShell,
	MetricStat,
} from "@fe/console/components/kit/stat-card";
import { formatNumber } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { ReactNode } from "react";
import type { UserDetail, UserOrganization } from "../types";

type UserMetric = {
	label: string;
	value: ReactNode;
	hint: string;
	href?: string;
};

const CELL =
	"group/metric relative block p-4 [&:nth-child(2n)]:border-l lg:[&:not(:first-child)]:border-l border-stroke-soft-100 dark:border-stroke-soft-100/40 max-lg:[&:nth-child(n+3)]:border-t";

export function UserMetrics({
	user,
	primaryOrg,
}: {
	user: UserDetail;
	primaryOrg: UserOrganization | null;
}): React.JSX.Element {
	const items: UserMetric[] = [
		{
			label: "Organizations",
			value: user.organizations.length,
			hint: primaryOrg ? `Primary: ${primaryOrg.name}` : "No memberships",
		},
		{
			label: "API keys",
			value: user.apiKeys.length,
			hint: `${user.apiKeys.filter((k) => k.enabled).length} enabled`,
		},
		{
			label: "Support threads",
			value: user.supportConversations.length,
			hint: `${user.supportConversations.filter((t) => t.status === "open").length} open`,
			href: user.supportConversations[0]
				? `/support?c=${user.supportConversations[0].id}`
				: "/support",
		},
		{
			label: "Credits (primary)",
			value: formatNumber(primaryOrg?.creditsRemaining),
			hint: primaryOrg
				? `${formatNumber(primaryOrg.creditsUsed)} used of ${formatNumber(primaryOrg.monthlyCredits)} monthly${
						primaryOrg.prepaidCredits
							? ` · + ${formatNumber(primaryOrg.prepaidCredits)} prepaid`
							: ""
					}`
				: "-",
			href: primaryOrg ? `/credits?organizationId=${primaryOrg.id}` : undefined,
		},
	];

	return (
		<HomeCardShell innerClassName="grid grid-cols-2 lg:grid-cols-4">
			{items.map((item) => {
				const body = (
					<MetricStat label={item.label} value={item.value} hint={item.hint} />
				);
				return item.href ? (
					<Link
						key={item.label}
						href={item.href}
						className={cn(
							CELL,
							"transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.03]",
						)}
					>
						{body}
						<Icon
							name="arrow-up-right"
							className="absolute top-4 right-4 size-3.5 text-text-soft-400 opacity-0 transition-opacity group-hover/metric:opacity-100"
						/>
					</Link>
				) : (
					<div key={item.label} className={CELL}>
						{body}
					</div>
				);
			})}
		</HomeCardShell>
	);
}
