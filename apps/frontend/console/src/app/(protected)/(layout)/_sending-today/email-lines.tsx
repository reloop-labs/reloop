"use client";

import { formatDateTime } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { emailStatusTone } from "@reloop/ui/email-status";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import type { ReactElement, ReactNode } from "react";
import { formatListTime, recipientSummary, recipientTitle } from "./format";
import type { EmailListItem } from "./types";

/** Status as a small coloured pill, worded for people ("Delivered", "Bounced"). */
export function EmailStatusPill({ status }: { status: string }): ReactElement {
	const tone = emailStatusTone(status);
	const label =
		tone.key === "failed" || tone.key === "unknown"
			? status.charAt(0).toUpperCase() + status.slice(1).toLowerCase()
			: tone.label;
	return (
		<span
			className={cn(
				"inline-flex shrink-0 items-center gap-1 rounded-full px-2 py-0.5 font-medium text-[11px]",
				tone.badge,
			)}
		>
			<Icon name={tone.icon} className="h-3 w-3" />
			{label}
		</span>
	);
}

/**
 * Compact email list: time, (optional org), recipient, subject, status.
 * Each line opens the email. Below `sm` a line wraps in two: time, who
 * (the organization when shown, else the recipient) and status on top, the
 * subject underneath, so the subject never collapses on a phone.
 */
export function EmailLines({
	emails,
	orgLabel,
}: {
	emails: EmailListItem[];
	/** When set, shows an organization column (latest emails across orgs). */
	orgLabel?: (email: EmailListItem) => ReactNode;
}): ReactElement {
	return (
		<ul className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
			{emails.map((email) => (
				<li key={email.id}>
					<Link
						href={`/emails/${email.id}`}
						className="flex min-w-0 items-center gap-3 px-4 py-2 text-[13px] transition-colors hover:bg-bg-weak-50 max-sm:flex-wrap max-sm:gap-x-2 max-sm:gap-y-0.5 dark:hover:bg-white/[0.04]"
					>
						<span
							className="w-[86px] shrink-0 text-text-soft-400 tabular-nums max-sm:order-1 max-sm:w-auto"
							title={formatDateTime(email.createdAt)}
						>
							{formatListTime(email.createdAt)}
						</span>
						{orgLabel ? (
							<span className="w-[140px] shrink-0 truncate font-medium text-text-strong-950 max-sm:order-2 max-sm:w-auto max-sm:min-w-0 max-sm:flex-1">
								{orgLabel(email)}
							</span>
						) : null}
						<span
							className={cn(
								"w-[200px] shrink-0 truncate text-text-sub-600 max-md:w-[140px]",
								orgLabel
									? "max-sm:hidden"
									: "max-sm:order-2 max-sm:w-auto max-sm:min-w-0 max-sm:flex-1",
							)}
							title={recipientTitle(email.toEmails)}
						>
							{recipientSummary(email.toEmails)}
						</span>
						<span
							className="min-w-0 flex-1 truncate text-text-strong-950 max-sm:order-4 max-sm:basis-full"
							title={email.subject}
						>
							{email.subject || "(no subject)"}
						</span>
						<span className="shrink-0 max-sm:order-3">
							<EmailStatusPill status={email.status} />
						</span>
					</Link>
				</li>
			))}
		</ul>
	);
}

export function EmailLinesSkeleton({
	rows = 5,
}: {
	rows?: number;
}): ReactElement {
	return (
		<div className="divide-y divide-stroke-soft-100 dark:divide-stroke-soft-100/40">
			{Array.from({ length: rows }).map((_, i) => (
				<div key={i} className="flex items-center gap-3 px-4 py-2.5">
					<Skeleton className="h-3.5 w-14" />
					<Skeleton className="h-3.5 w-36" />
					<Skeleton className="h-3.5 flex-1" />
					<Skeleton className="h-4 w-16 rounded-full" />
				</div>
			))}
		</div>
	);
}
