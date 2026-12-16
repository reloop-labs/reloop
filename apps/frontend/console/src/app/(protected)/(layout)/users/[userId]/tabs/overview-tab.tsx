"use client";

import { SectionCard } from "@fe/console/components/kit/section-card";
import { EmptyState } from "@fe/console/components/kit/states";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import { formatDateTime, formatNumber } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import { isProPlan, planLabel } from "../plan";
import type { UserDetail, UserOrganization } from "../types";

type QuickLink = { label: string; href: string; hint: string; icon: string };

export function OverviewTab({
	user,
	primaryOrg,
	onViewOrganizations,
	onConvert,
}: {
	user: UserDetail;
	primaryOrg: UserOrganization | null;
	onViewOrganizations: () => void;
	onConvert: (orgId: string) => void;
}): React.JSX.Element {
	const identity: Array<[string, string]> = [
		["Name", user.name],
		["Email", user.email],
		["User ID", user.id],
		["Platform role", user.role],
		["Status", user.banned ? "Banned" : "Active"],
		["Ban reason", user.banReason || "-"],
		["Email verified", user.emailVerified ? "Yes" : "No"],
		["Created", formatDateTime(user.createdAt)],
		["Updated", formatDateTime(user.updatedAt)],
	];

	const quickLinks = [
		primaryOrg
			? {
					label: "Org hub",
					href: `/organizations/${primaryOrg.id}`,
					hint: primaryOrg.name,
					icon: "modules",
				}
			: null,
		primaryOrg
			? {
					label: "Org ledger",
					href: `/credits?organizationId=${primaryOrg.id}`,
					hint: "Credits history",
					icon: "invoice",
				}
			: null,
		primaryOrg
			? {
					label: "Failed emails",
					href: `/emails?organizationId=${primaryOrg.id}&status=failed`,
					hint: "Delivery issues",
					icon: "alert-circle",
				}
			: null,
		{
			label: "Support inbox",
			href: user.supportConversations[0]
				? `/support?c=${user.supportConversations[0].id}`
				: "/support",
			hint: "Customer threads",
			icon: "headset",
		},
	].filter((item): item is QuickLink => item !== null);

	return (
		<div className="grid gap-4 lg:grid-cols-2">
			<SectionCard title="Identity">
				<dl className="divide-y divide-stroke-soft-100 px-4 py-1 dark:divide-stroke-soft-100/40">
					{identity.map(([label, value]) => (
						<div
							key={label}
							className="flex items-start justify-between gap-4 py-2.5"
						>
							<dt className="text-[12px] text-text-sub-600">{label}</dt>
							<dd className="max-w-[65%] break-all text-right font-medium text-[12px] text-text-strong-950">
								{value}
							</dd>
						</div>
					))}
				</dl>
			</SectionCard>

			<SectionCard
				title="Quick links"
				description="Jump straight into the jobs you do most"
			>
				<div className="grid gap-2 p-3 sm:grid-cols-2">
					{quickLinks.map((item) => (
						<Link
							key={item.label}
							href={item.href}
							className="group/link flex items-start gap-3 rounded-xl border border-stroke-soft-100 p-3 transition-colors hover:bg-bg-weak-50 dark:border-stroke-soft-100/40 dark:hover:bg-white/[0.04]"
						>
							<span className="flex size-7 shrink-0 items-center justify-center rounded-lg bg-bg-weak-50 text-text-sub-600 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
								<Icon name={item.icon} className="size-3.5" />
							</span>
							<span className="min-w-0 flex-1">
								<span className="block font-medium text-[13px] text-text-strong-950">
									{item.label}
								</span>
								<span className="block truncate text-[12px] text-text-sub-600">
									{item.hint}
								</span>
							</span>
							<Icon
								name="arrow-right"
								className="mt-1 size-3.5 shrink-0 text-text-soft-400 transition-transform group-hover/link:translate-x-0.5"
							/>
						</Link>
					))}
				</div>
			</SectionCard>

			<SectionCard
				title="Organizations preview"
				className="lg:col-span-2"
				action={
					<Button.Root
						variant="neutral"
						mode="ghost"
						size="xxsmall"
						className="rounded-lg"
						onClick={onViewOrganizations}
					>
						View all
						<Icon name="arrow-right" className="size-3" />
					</Button.Root>
				}
			>
				{user.organizations.length === 0 ? (
					<EmptyState
						icon="modules"
						title="No organizations"
						description="Not a member of any organization."
					/>
				) : (
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{user.organizations.slice(0, 4).map((org) => {
							const isPro = isProPlan(org.planId);
							return (
								<div
									key={org.memberId}
									className="flex flex-wrap items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]"
								>
									<Link
										href={`/organizations/${org.id}`}
										className="min-w-0 flex-1"
									>
										<p className="truncate font-medium text-[13px] text-text-strong-950">
											{org.name}
										</p>
										<p className="truncate text-[12px] text-text-sub-600">
											{org.slug} · {org.domainCount} domains ·{" "}
											{formatNumber(org.creditsRemaining)} credits
											{org.prepaidCredits
												? ` + ${formatNumber(org.prepaidCredits)} prepaid`
												: ""}
										</p>
									</Link>
									<div className="flex items-center gap-2">
										<StatusPill
											status={planLabel(org.planId)}
											tone={isPro ? "green" : "gray"}
										/>
										<StatusPill status={org.status} />
										<StatusPill status={org.role} />
										{isPro ? null : (
											<Button.Root
												size="xxsmall"
												variant="neutral"
												mode="stroke"
												className="rounded-lg"
												onClick={(e) => {
													e.preventDefault();
													onConvert(org.id);
												}}
											>
												<Icon name="rocket" className="size-3" />
												To Pro
											</Button.Root>
										)}
									</div>
								</div>
							);
						})}
					</div>
				)}
			</SectionCard>
		</div>
	);
}
