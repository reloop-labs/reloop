"use client";

import { ErrorState } from "@fe/console/components/kit/states";
import { adminGet } from "@fe/console/lib/admin-api";
import { Icon } from "@reloop/ui/icon";
import Link from "next/link";
import type { ReactElement } from "react";
import useSWR from "swr";
import { EmailLines, EmailLinesSkeleton } from "./email-lines";
import { breakdownLine } from "./format";
import type { EmailListResponse, OrgSendingRow } from "./types";

const LIMIT = 20;

/** Inline panel under an expanded organization row. */
export function OrgEmailsPanel({
	row,
	since,
	refreshInterval,
}: {
	row: OrgSendingRow;
	since: string;
	refreshInterval: number;
}): ReactElement {
	const { data, error, mutate } = useSWR<EmailListResponse>(
		["/emails", "org", row.organizationId, since],
		() =>
			adminGet<EmailListResponse>("/emails", {
				organizationId: row.organizationId,
				since,
				limit: LIMIT,
			}),
		{ refreshInterval, keepPreviousData: true },
	);

	const domains = row.topDomains.map((d) => d.domain).filter(Boolean);
	const allEmailsHref = `/emails?${new URLSearchParams({
		organizationId: row.organizationId,
		since,
	}).toString()}`;
	const shown = data?.items.length ?? 0;
	const total = data?.total ?? 0;

	return (
		<div className="border-stroke-soft-100 border-t bg-bg-weak-50/40 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]">
			<p className="px-4 pt-3 pb-2 text-[12px] text-text-sub-600">
				{breakdownLine(row)}
				{domains.length > 0 ? (
					<>
						{" · from "}
						<span className="text-text-strong-950">{domains.join(", ")}</span>
					</>
				) : null}
			</p>

			<div className="mx-3 overflow-hidden rounded-xl border border-stroke-soft-100 bg-bg-white-0 dark:border-stroke-soft-100/40 dark:bg-black">
				{error && !data ? (
					<ErrorState
						title="Couldn't load this organization's emails"
						onRetry={() => void mutate()}
					/>
				) : !data ? (
					<EmailLinesSkeleton rows={4} />
				) : data.items.length === 0 ? (
					<p className="px-4 py-6 text-center text-[13px] text-text-sub-600">
						No emails in this period
					</p>
				) : (
					<EmailLines emails={data.items} />
				)}
			</div>

			<div className="flex flex-wrap items-center justify-between gap-2 px-4 py-2.5 text-[12px]">
				<span className="text-text-soft-400 tabular-nums">
					{data && total > shown
						? `Showing the newest ${shown.toLocaleString()} of ${total.toLocaleString()}`
						: null}
				</span>
				<div className="flex items-center gap-4">
					<Link
						href={allEmailsHref}
						className="inline-flex items-center gap-1 font-medium text-text-sub-600 transition-colors hover:text-text-strong-950"
					>
						All emails from this org
						<Icon name="arrow-right" className="h-3 w-3" />
					</Link>
					<Link
						href={`/organizations/${row.organizationId}`}
						className="inline-flex items-center gap-1 font-medium text-text-sub-600 transition-colors hover:text-text-strong-950"
					>
						Open organization
						<Icon name="arrow-right" className="h-3 w-3" />
					</Link>
				</div>
			</div>
		</div>
	);
}
