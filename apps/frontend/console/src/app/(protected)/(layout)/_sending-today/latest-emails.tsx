"use client";

import {
	SectionCard,
	SectionLink,
} from "@fe/console/components/kit/section-card";
import { ErrorState } from "@fe/console/components/kit/states";
import { adminGet } from "@fe/console/lib/admin-api";
import type { ReactElement, ReactNode } from "react";
import useSWR from "swr";
import { EmailLines, EmailLinesSkeleton } from "./email-lines";
import type { EmailListItem, EmailListResponse } from "./types";

const LIMIT = 15;

/**
 * The organization's name; for a deleted organization, the sending domain,
 * styled and titled so it never passes for a name.
 */
function orgLabel(email: EmailListItem): ReactNode {
	if (email.organizationName) return email.organizationName;
	return (
		<span className="font-normal text-text-soft-400" title="Sending domain">
			{email.fromEmail.split("@")[1] ?? email.fromEmail}
		</span>
	);
}

/** Newest emails across every organization in the window. */
export function LatestEmails({
	since,
	refreshInterval,
}: {
	since: string;
	refreshInterval: number;
}): ReactElement {
	// `count: false`: this card never shows a total, and counting the whole
	// window on every refresh is the expensive part of the list.
	const { data, error, mutate } = useSWR<EmailListResponse>(
		["/emails", "latest", since],
		() =>
			adminGet<EmailListResponse>("/emails", {
				since,
				limit: LIMIT,
				count: false,
			}),
		{ refreshInterval, keepPreviousData: true },
	);

	return (
		<SectionCard
			title="Latest emails"
			description="Newest first, from every organization"
			action={<SectionLink href="/emails">See all emails</SectionLink>}
		>
			{error && !data ? (
				<ErrorState
					title="Couldn't load the latest emails"
					onRetry={() => void mutate()}
				/>
			) : !data ? (
				<EmailLinesSkeleton rows={6} />
			) : data.items.length === 0 ? (
				<p className="px-4 py-6 text-center text-[13px] text-text-sub-600">
					No emails in this period.
				</p>
			) : (
				<EmailLines emails={data.items} orgLabel={orgLabel} />
			)}
		</SectionCard>
	);
}
