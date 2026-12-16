"use client";

import {
	HomeCardHeader,
	HomeCardShell,
	MetricStat,
} from "@fe/console/components/kit/stat-card";
import { StatusPill } from "@fe/console/components/kit/status-pill";
import {
	formatDateTime,
	formatNumber,
	formatRelativeTime,
} from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import Link from "next/link";
import type { ReactElement, ReactNode } from "react";
import { DomainWarmupCard } from "../components/domain-warmup-card";
import { OrgMetrics } from "../components/org-metrics";
import { SectionButton } from "../components/tab-section";
import {
	type CapTarget,
	type OrgDetail,
	planLabel,
	type TabId,
} from "../types";

function Card({
	title,
	description,
	action,
	children,
	className,
}: {
	title: string;
	description?: string;
	action?: ReactNode;
	children: ReactNode;
	className?: string;
}): ReactElement {
	return (
		<HomeCardShell
			className={className}
			innerClassName="dark:bg-black"
			header={
				<HomeCardHeader>
					<div className="min-w-0">
						<span className="font-medium text-[13px] text-text-strong-950">
							{title}
						</span>
						{description ? (
							<span className="ml-2 text-[12px] text-text-soft-400">
								{description}
							</span>
						) : null}
					</div>
					{action}
				</HomeCardHeader>
			}
		>
			{children}
		</HomeCardShell>
	);
}

function EmptyLine({ children }: { children: ReactNode }): ReactElement {
	return (
		<p className="px-4 py-8 text-center text-[12px] text-text-sub-600">
			{children}
		</p>
	);
}

export function OverviewTab({
	data,
	onRequestCap,
	onTopup,
	onNavigate,
}: {
	data: OrgDetail;
	onRequestCap: (target: CapTarget) => void;
	onTopup: () => void;
	onNavigate: (tab: TabId) => void;
}): ReactElement {
	const planLine = data.plan
		? `${planLabel(data.plan.planId)} · ${data.plan.monthlyEmails.toLocaleString()}/mo`
		: "Free · 6,000/mo";

	return (
		<div className="space-y-4">
			<OrgMetrics data={data} onNavigate={onNavigate} />
			<DomainWarmupCard data={data} onRequestCap={onRequestCap} />
			<div className="grid gap-4 lg:grid-cols-2">
				<Card title="Organization profile">
					<dl className="divide-y divide-stroke-soft-100 px-4 py-1 dark:divide-stroke-soft-100/40">
						{(
							[
								["Name", data.name],
								["Slug", data.slug],
								["Status", data.status],
								["Plan", planLine],
								["Billing email", data.billingEmail || "-"],
								["Billing name", data.billingName || "-"],
								["External customer", data.externalCustomerId || "-"],
								["Org ID", data.id],
								["Created", formatDateTime(data.createdAt)],
								["Updated", formatDateTime(data.updatedAt)],
							] as const
						).map(([label, value]) => (
							<div
								key={label}
								className="flex items-start justify-between gap-4 py-2.5"
							>
								<dt className="text-[12px] text-text-sub-600">{label}</dt>
								<dd className="max-w-[60%] break-all text-right font-medium text-[12px] text-text-strong-950">
									{value}
								</dd>
							</div>
						))}
					</dl>
				</Card>

				<Card
					title="Plan usage"
					description={planLine}
					action={<SectionButton onClick={onTopup}>Top up</SectionButton>}
				>
					{data.credits ? (
						<div>
							<div className="grid grid-cols-3 gap-3 p-4">
								<MetricStat
									label="Remaining"
									value={formatNumber(data.credits.creditsRemaining)}
								/>
								<MetricStat
									label="Used"
									value={formatNumber(data.credits.creditsUsed)}
								/>
								<MetricStat
									label="Monthly"
									value={formatNumber(data.credits.monthlyCredits)}
								/>
								{data.plan?.planId === "payg" ||
								data.credits.prepaidCredits > 0 ||
								data.credits.prepaidExpiresAt ? (
									<div className="col-span-3 flex items-baseline justify-between gap-3 rounded-xl bg-bg-weak-50 px-3 py-2 dark:bg-white/[0.04]">
										<div>
											<p className="text-[11px] text-text-sub-600">
												Prepaid credits (spent after the monthly pool)
											</p>
											<p className="mt-0.5 font-semibold text-[16px] text-text-strong-950 tabular-nums">
												{formatNumber(data.credits.prepaidCredits)}
											</p>
										</div>
										<p className="text-right text-[12px] text-text-sub-600">
											{data.credits.prepaidExpiresAt
												? `${
														new Date(data.credits.prepaidExpiresAt) > new Date()
															? "Valid until"
															: "Expired"
													} ${formatDateTime(data.credits.prepaidExpiresAt)}`
												: "No prepaid balance"}
										</p>
									</div>
								) : null}
								<div className="col-span-3 text-[12px] text-text-sub-600">
									Period {formatDateTime(data.credits.currentPeriodStart)} →{" "}
									{formatDateTime(data.credits.currentPeriodEnd)} · status{" "}
									{data.credits.status}
								</div>
							</div>
							<div className="divide-y divide-stroke-soft-100 border-stroke-soft-100 border-t dark:divide-stroke-soft-100/40 dark:border-stroke-soft-100/40">
								{[
									{
										label: "Custom domains",
										used: data.domains.length,
										limit: data.plan?.maxCustomDomains ?? 3,
									},
									{
										label: "Webhooks",
										used: data.webhooks.length,
										limit: data.plan?.maxWebhooks ?? 3,
									},
									{
										label: "Agent inboxes",
										used: data.counts.mailboxes,
										limit: data.plan?.maxAgentInboxes ?? 3,
									},
								].map((row) => {
									const remaining = Math.max(0, row.limit - row.used);
									const pct =
										row.limit > 0
											? Math.min(100, (row.used / row.limit) * 100)
											: 0;
									const isAt = row.used >= row.limit;
									return (
										<div key={row.label} className="px-4 py-3">
											<div className="flex items-baseline justify-between gap-2">
												<p className="font-medium text-[12px] text-text-strong-950">
													{row.label}
												</p>
												<p className="text-[12px] text-text-sub-600 tabular-nums">
													{row.used} / {row.limit}{" "}
													<span className={isAt ? "text-warning-base" : ""}>
														· {remaining} remaining
													</span>
												</p>
											</div>
											<div className="mt-1.5 h-1.5 w-full overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.06]">
												<div
													className={cn(
														"h-full rounded-full",
														isAt ? "bg-warning-base" : "bg-text-strong-950",
													)}
													style={{ width: `${pct}%` }}
												/>
											</div>
										</div>
									);
								})}
								{data.counts.mailboxes > 0 && data.mailboxes.length > 0 ? (
									<div className="bg-bg-weak-50/40 px-4 py-3 dark:bg-white/[0.02]">
										<p className="mb-2 font-medium text-[10px] text-text-soft-400 uppercase tracking-wider">
											Used inboxes: {data.mailboxes.length}{" "}
											{data.mailboxes.length === 1 ? "inbox" : "inboxes"}
										</p>
										<div className="space-y-2">
											{data.mailboxes.map((mb) => (
												<div
													key={mb.id}
													className="flex items-center justify-between gap-3 rounded-xl border border-stroke-soft-100 bg-bg-white-0 px-3 py-2.5 dark:border-stroke-soft-100/40 dark:bg-black"
												>
													<div className="min-w-0 flex-1">
														<p className="truncate font-medium text-[12px] text-text-strong-950">
															{mb.email}
														</p>
														<p className="truncate text-[11px] text-text-sub-600">
															{mb.displayName ? `${mb.displayName} · ` : ""}
															{mb.domain || "-"} ·{" "}
															{formatDateTime(mb.createdAt)}
														</p>
													</div>
													<StatusPill status={mb.status} />
												</div>
											))}
										</div>
									</div>
								) : data.counts.mailboxes === 0 ? (
									<div className="px-4 py-3 text-[12px] text-text-sub-600">
										No agent inboxes yet (
										{data.plan
											? `${data.plan.maxAgentInboxes} available`
											: "1 available"}{" "}
										on {planLabel(data.plan?.planId)})
									</div>
								) : null}
								<div className="flex items-center justify-between gap-3 px-4 py-3 text-[12px]">
									<span className="text-text-sub-600">Attachment limit</span>
									<span className="font-medium text-text-strong-950 tabular-nums">
										{data.plan
											? `${(data.plan.maxAttachmentBytes / (1024 * 1024)).toFixed(0)} MB`
											: "1 MB"}
									</span>
								</div>
							</div>
						</div>
					) : (
						<EmptyLine>No credits provisioned</EmptyLine>
					)}
				</Card>

				<Card
					title="Delivery (7 days)"
					description="Volume by status for the last week"
					className="lg:col-span-2"
				>
					<div className="grid gap-px bg-stroke-soft-100 sm:grid-cols-4 dark:bg-stroke-soft-100/40 [&>*]:bg-bg-white-0 dark:[&>*]:bg-black">
						{(
							[
								["Sent", data.emailStats.week.sent, "default"],
								["Delivered", data.emailStats.week.delivered, "success"],
								[
									"Failed",
									data.emailStats.week.failed,
									data.emailStats.week.failed > 0 ? "error" : "default",
								],
								[
									"Bounced",
									data.emailStats.week.bounced,
									data.emailStats.week.bounced > 0 ? "warning" : "default",
								],
							] as const
						).map(([label, value, tone]) => (
							<div key={label} className="p-4">
								<MetricStat
									label={label}
									value={formatNumber(value)}
									tone={tone}
								/>
							</div>
						))}
					</div>
				</Card>

				<Card
					title="Recent members"
					action={
						<SectionButton onClick={() => onNavigate("members")}>
							View all
						</SectionButton>
					}
				>
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{data.members.slice(0, 5).map((m) => (
							<Link
								key={m.id}
								href={`/users/${m.userId}`}
								className="flex items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]"
							>
								<div className="min-w-0">
									<p className="truncate font-medium text-[13px] text-text-strong-950">
										{m.userName}
									</p>
									<p className="truncate text-[12px] text-text-sub-600">
										{m.userEmail}
									</p>
								</div>
								<StatusPill status={m.role} />
							</Link>
						))}
						{data.members.length === 0 ? (
							<EmptyLine>No members</EmptyLine>
						) : null}
					</div>
				</Card>

				<Card
					title="Recent emails"
					action={
						<SectionButton onClick={() => onNavigate("emails")}>
							View all
						</SectionButton>
					}
				>
					<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
						{data.recentEmails.slice(0, 6).map((e) => (
							<Link
								key={e.id}
								href={`/emails/${e.id}`}
								className="flex items-center justify-between gap-3 px-4 py-3 transition-colors hover:bg-bg-weak-50 dark:hover:bg-white/[0.04]"
							>
								<div className="min-w-0 flex-1">
									<p className="truncate font-medium text-[13px] text-text-strong-950">
										{e.subject || "(no subject)"}
									</p>
									<p className="mt-0.5 truncate text-[12px] text-text-sub-600">
										{e.fromEmail} · {formatRelativeTime(e.createdAt)}
									</p>
								</div>
								<StatusPill status={e.status} />
							</Link>
						))}
						{data.recentEmails.length === 0 ? (
							<EmptyLine>No emails yet</EmptyLine>
						) : null}
					</div>
				</Card>
			</div>
		</div>
	);
}
