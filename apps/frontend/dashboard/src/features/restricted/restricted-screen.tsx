"use client";

import { cn } from "@reloop/ui/cn";
import {
	Ban,
	Check,
	CreditCard,
	MessageSquare,
	ShieldAlert,
	UserRound,
} from "lucide-react";
import Link from "next/link";
import type { ReactNode } from "react";
import { SupportChatPanel } from "#/features/dashboard/layout/support-chat-panel";
import { HomeCardShell } from "#/features/home/components/home-card-shell";

const FALLBACK_MESSAGE =
	"We paused sending on your account. Message our team here and we'll review it quickly.";

function formatSince(since: string | null): string | null {
	if (!since) return null;
	const date = new Date(since);
	if (Number.isNaN(date.getTime())) return null;
	return date.toLocaleString(undefined, {
		day: "numeric",
		month: "short",
		year: "numeric",
		hour: "2-digit",
		minute: "2-digit",
	});
}

function ListRow({
	icon,
	tone,
	children,
}: {
	icon: ReactNode;
	tone: "ok" | "paused";
	children: ReactNode;
}) {
	return (
		<li className="flex items-start gap-2.5 py-1.5">
			<span
				aria-hidden
				className={cn(
					"mt-0.5 flex size-5 shrink-0 items-center justify-center rounded-full",
					tone === "ok"
						? "bg-success-lighter text-success-base"
						: "bg-error-lighter text-error-base",
				)}
			>
				{icon}
			</span>
			<span className="text-paragraph-sm text-text-sub-600 dark:text-white/70">
				{children}
			</span>
		</li>
	);
}

const LINK_CLASS =
	"font-medium text-text-strong-950 underline decoration-stroke-soft-200 underline-offset-2 hover:decoration-current dark:text-white";

/**
 * Full-content "Account restricted" screen: why sending is paused, what still
 * works, and the support chat so the customer can reach the team right here.
 */
export function RestrictedScreen({
	message,
	since,
}: {
	message: string | null;
	since: string | null;
}) {
	const sinceLabel = formatSince(since);

	return (
		<div className="mx-auto w-full max-w-6xl px-4 py-6 sm:px-6 lg:px-8">
			<div className="grid items-start gap-6 lg:grid-cols-2">
				<div className="flex flex-col gap-5">
					<header className="pt-2">
						<div className="flex items-center gap-2.5">
							<ShieldAlert
								aria-hidden
								className="size-6 shrink-0 text-error-base"
							/>
							<h1 className="font-semibold text-[26px] text-text-strong-950 tracking-tight dark:text-white">
								Account restricted
							</h1>
						</div>
						<p className="mt-1.5 text-paragraph-sm text-text-sub-600 dark:text-white/60">
							Sending is paused for this workspace
							{sinceLabel ? (
								<>
									{" "}
									since <time dateTime={since ?? undefined}>{sinceLabel}</time>
								</>
							) : null}
							.
						</p>
					</header>

					<HomeCardShell
						header={
							<p className="font-medium text-label-sm text-text-strong-950 dark:text-white">
								Message from our team
							</p>
						}
						className="h-auto"
					>
						<div className="px-5 py-4">
							<p className="whitespace-pre-line text-paragraph-sm text-text-strong-950 leading-relaxed dark:text-white/90">
								{message?.trim() ? message : FALLBACK_MESSAGE}
							</p>
						</div>
					</HomeCardShell>

					<HomeCardShell
						header={
							<p className="font-medium text-label-sm text-text-strong-950 dark:text-white">
								What still works
							</p>
						}
						className="h-auto"
					>
						<div className="px-5 py-3">
							<ul>
								<ListRow
									tone="ok"
									icon={<MessageSquare className="size-3" strokeWidth={2.5} />}
								>
									Chat with our team here or on the{" "}
									<Link href="/help" className={LINK_CLASS}>
										Help
									</Link>{" "}
									page.
								</ListRow>
								<ListRow
									tone="ok"
									icon={<CreditCard className="size-3" strokeWidth={2.5} />}
								>
									View invoices and manage your plan in{" "}
									<Link href="/settings/billing" className={LINK_CLASS}>
										Billing
									</Link>
									.
								</ListRow>
								<ListRow
									tone="ok"
									icon={<UserRound className="size-3" strokeWidth={2.5} />}
								>
									Update your{" "}
									<Link href="/settings/profile" className={LINK_CLASS}>
										profile
									</Link>{" "}
									or sign out from the menu at the top right.
								</ListRow>
								<ListRow
									tone="ok"
									icon={<Check className="size-3" strokeWidth={2.5} />}
								>
									Your contacts, templates and settings stay as they are.
								</ListRow>
								<ListRow
									tone="paused"
									icon={<Ban className="size-3" strokeWidth={2.5} />}
								>
									Sending through the API, SMTP, campaigns and automations is
									paused until we review your account.
								</ListRow>
							</ul>
						</div>
					</HomeCardShell>
				</div>

				<section
					aria-label="Support chat"
					className="flex h-[calc(100dvh-5.75rem)] min-h-[480px] flex-col overflow-hidden rounded-[20px] border border-stroke-soft-100 bg-white lg:sticky lg:top-[4.25rem] dark:border-stroke-soft-100/70 dark:bg-black"
				>
					<SupportChatPanel />
				</section>
			</div>
		</div>
	);
}

/** Slim banner for pages a restricted workspace can still open. */
export function RestrictedBanner() {
	return (
		<div
			role="alert"
			className="border-error-light border-b bg-error-lighter px-4 py-2 text-error-base sm:px-6 lg:px-8"
		>
			<p className="flex flex-wrap items-center gap-x-2 gap-y-1 text-paragraph-sm">
				<ShieldAlert aria-hidden className="size-4 shrink-0" />
				<span className="font-medium">
					Sending is paused on this workspace.
				</span>
				<Link
					href="/restricted"
					className="font-medium underline underline-offset-2 hover:no-underline"
				>
					See why and message our team
				</Link>
			</p>
		</div>
	);
}
