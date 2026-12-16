"use client";

import { Callout } from "@fe/console/components/kit/callout";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import type { ReactElement } from "react";
import type { CapTarget, OrgDetail } from "../types";

/** Overview card for domains still under the new-domain daily cap. */
export function DomainWarmupCard({
	data,
	onRequestCap,
}: {
	data: OrgDetail;
	onRequestCap: (target: CapTarget) => void;
}): ReactElement | null {
	const warming = data.domains.filter((d) => d.dailyCap !== null);
	if (warming.length === 0) return null;
	const atCap = warming.filter(
		(d) => d.dailyCap !== null && d.sentToday >= d.dailyCap,
	);
	const nextCapFor = (age: number) => {
		if (age <= 1) return { cap: 50, in: `${2 - age} day(s)` };
		if (age <= 3) return { cap: 100, in: `${4 - age} day(s)` };
		if (age <= 7) return { cap: 250, in: `${8 - age} day(s)` };
		if (age <= 14) return { cap: 500, in: `${15 - age} day(s)` };
		if (age <= 30)
			return {
				cap: null,
				label: "Dynamic" as const,
				in: `${31 - age} day(s)`,
			};
		return null;
	};
	const requestFirst = (): void => {
		const target = atCap[0] ?? warming.find((d) => d.dailyCap !== null);
		if (!target || target.dailyCap === null) return;
		onRequestCap({
			id: target.id,
			domain: target.domain,
			current: target.dailyCap,
			value: String(target.dailyCap),
			reason: "",
		});
	};
	return (
		<Callout
			tone={atCap.length ? "error" : "warning"}
			icon={atCap.length ? "limit" : "hourglass"}
			title={
				atCap.length
					? `${atCap.length} domain${atCap.length > 1 ? "s" : ""} at daily limit. New sends are paused until UTC midnight`
					: `${warming.length} domain${warming.length > 1 ? "s are" : " is"} warming up. Daily sends are throttled for the first 30 days`
			}
			actions={
				<Button.Root
					type="button"
					variant="neutral"
					mode="filled"
					size="xsmall"
					onClick={requestFirst}
				>
					Increase limit
				</Button.Root>
			}
		>
			<p>
				Applies to{" "}
				<span className="font-medium text-text-strong-950">
					all plans (Free / Pro / Growth / Enterprise)
				</span>{" "}
				to protect reputation and block scam bulk sends from cheap, newly bought
				domains. Caps rise automatically as the domain ages. Admins can raise a
				cap now with “Increase limit” (audit-logged).
			</p>
			<div className="mt-3 space-y-2.5">
				{warming.map((d) => {
					const pct = d.dailyCap
						? Math.min(100, (d.sentToday / d.dailyCap) * 100)
						: 0;
					const remaining =
						d.dailyCap === null ? null : Math.max(0, d.dailyCap - d.sentToday);
					const band = nextCapFor(d.ageDays);
					// An override above the next band means no change on that day.
					const next =
						band?.cap != null && d.dailyCap !== null && band.cap <= d.dailyCap
							? null
							: band;
					const isAt = d.dailyCap !== null && d.sentToday >= d.dailyCap;
					return (
						<div
							key={d.id}
							className="rounded-xl border border-stroke-soft-100 bg-bg-white-0 px-3 py-2.5 dark:border-stroke-soft-100/40 dark:bg-black"
						>
							<div className="flex flex-wrap items-baseline justify-between gap-2">
								<span className="font-medium font-mono text-[12px] text-text-strong-950">
									{d.domain}
									{d.dailyCapOverride != null ? (
										<span
											className="ml-1.5 rounded-full bg-information-base/10 px-1.5 py-0.5 font-medium font-sans text-[10px] text-information-base ring-1 ring-information-base/20"
											title={`Admin override (automatic would be ${d.ageCap ?? "dynamic"})`}
										>
											raised
										</span>
									) : null}
								</span>
								<span className="flex flex-wrap items-center gap-1.5">
									<span
										className={cn(
											"rounded-full px-2 py-0.5 font-medium text-[11px] ring-1",
											isAt
												? "bg-error-base/10 text-error-base ring-error-base/20"
												: "bg-warning-base/10 text-warning-base ring-warning-base/20",
										)}
									>
										{d.ageDays}d old ·{" "}
										{d.dailyCap !== null
											? `${d.sentToday}/${d.dailyCap} today`
											: "Dynamic"}
									</span>
									<button
										type="button"
										onClick={() =>
											onRequestCap({
												id: d.id,
												domain: d.domain,
												current: d.dailyCap,
												value: String(d.dailyCap ?? ""),
												reason: "",
											})
										}
										className="rounded-full px-2 py-0.5 font-medium text-[11px] text-text-strong-950 ring-1 ring-stroke-soft-200 transition hover:bg-bg-weak-50 dark:ring-stroke-soft-100/40 dark:hover:bg-white/[0.06]"
									>
										Increase
									</button>
								</span>
							</div>
							<div className="mt-2 h-1.5 w-full overflow-hidden rounded-full bg-bg-weak-50 dark:bg-white/[0.08]">
								<div
									className={cn(
										"h-full rounded-full",
										isAt ? "bg-error-base" : "bg-warning-base",
									)}
									style={{ width: `${pct}%` }}
								/>
							</div>
							<div className="mt-1.5 flex flex-wrap justify-between gap-2 text-[11px] leading-relaxed">
								<span
									className={
										isAt ? "font-medium text-error-base" : "text-text-sub-600"
									}
								>
									{isAt ? "At cap, 0 left today" : `${remaining} left today`}
									{d.dailyCap !== null && d.ageDays <= 1
										? " · send only to highly engaged / verified contacts"
										: ""}
								</span>
								{next && d.dailyCapOverride == null && (
									<span className="text-text-soft-400">
										Next: {next.cap ?? next.label} in {next.in}{" "}
										{d.dailyCap !== null && next.cap
											? `(${d.dailyCap}→${next.cap})`
											: ""}
									</span>
								)}
							</div>
							{d.dailyCapOverride != null
								? (() => {
										const override = d.dailyCapOverride;
										const ageCap = d.ageCap ?? null;
										// Age bands move at the registration anniversary time, not UTC midnight.
										const anchor = new Date(
											d.registrarCreatedAt ?? d.createdAt,
										).getTime();
										const fmt = (ms: number) =>
											`${new Date(ms).toLocaleString("en-GB", {
												day: "numeric",
												month: "short",
												year: "numeric",
												hour: "2-digit",
												minute: "2-digit",
												timeZone: "UTC",
											})} UTC`;
										const today = new Date().toLocaleDateString("en-GB", {
											day: "numeric",
											month: "short",
											year: "numeric",
											timeZone: "UTC",
										});
										const bands = [
											{ fromDay: 2, cap: 50 },
											{ fromDay: 4, cap: 100 },
											{ fromDay: 8, cap: 250 },
											{ fromDay: 15, cap: 500 },
											{ fromDay: 31, cap: null },
										].filter((b) => b.fromDay > d.ageDays);
										const adminWinsToday =
											ageCap !== null && override >= ageCap;
										return (
											<div className="mt-2 rounded-lg border border-information-base/20 bg-information-base/[0.05] px-2.5 py-2 text-[11px] text-text-sub-600 leading-relaxed">
												<p className="font-medium text-information-base">
													Admin raised this domain's limit to{" "}
													{override.toLocaleString()}/day
												</p>
												<p className="mt-1">
													By age alone ({d.ageDays} day
													{d.ageDays === 1 ? "" : "s"} old), the daily cap would
													be{" "}
													<span className="font-medium text-text-strong-950">
														{ageCap === null
															? "dynamic (no age cap)"
															: ageCap.toLocaleString()}
													</span>
													. The higher of the admin limit and the age cap always
													applies, so the admin limit never lowers the automatic
													increases.
												</p>
												<p className="mt-1">
													<span className="font-medium text-text-strong-950">
														Today ({today}):{" "}
														{d.dailyCap === null
															? "no cap"
															: `${d.dailyCap.toLocaleString()} emails`}
													</span>{" "}
													{ageCap === null
														? "· domain is past warm-up, the admin limit no longer applies"
														: adminWinsToday
															? `· admin limit in use (age cap is ${ageCap.toLocaleString()})`
															: `· age cap in use (higher than admin limit ${override.toLocaleString()})`}
												</p>
												{bands.length > 0 ? (
													<ul className="mt-1.5 space-y-0.5">
														{bands.map((b) => {
															const effective =
																b.cap === null
																	? null
																	: Math.max(override, b.cap);
															return (
																<li key={b.fromDay}>
																	<span className="font-medium text-text-strong-950">
																		From {fmt(anchor + b.fromDay * 86_400_000)}:{" "}
																		{effective === null
																			? "no cap"
																			: `${effective.toLocaleString()}/day`}
																	</span>{" "}
																	{b.cap === null
																		? "· warm-up ends (30+ days), dynamic reputation-based sending"
																		: override >= b.cap
																			? `· admin limit still higher than age cap ${b.cap.toLocaleString()}, no change`
																			: `· age cap ${b.cap.toLocaleString()} takes over (higher than admin limit)`}
																</li>
															);
														})}
													</ul>
												) : null}
											</div>
										);
									})()
								: null}
						</div>
					);
				})}
			</div>
			<div className="mt-3 rounded-xl bg-bg-white-0/60 px-3 py-2.5 text-[11px] text-text-sub-600 leading-relaxed dark:bg-black/40">
				<p className="font-medium text-text-strong-950">How caps work</p>
				<p className="mt-1">
					<span className="font-mono">0–1d: 20</span> (highly engaged only) →{" "}
					<span className="font-mono">2–3d: 50</span> →{" "}
					<span className="font-mono">4–7d: 100</span> →{" "}
					<span className="font-mono">8–14d: 250</span> →{" "}
					<span className="font-mono">15–30d: 500</span> →{" "}
					<span className="font-mono">30d+: Dynamic</span> (reputation-based;
					Free still max 200/day). Caps are per-domain per UTC day and reset at
					00:00 UTC. If you hit the cap you’ll get{" "}
					<span className="font-mono">429 New domain daily limit reached</span>.
				</p>
			</div>
		</Callout>
	);
}
