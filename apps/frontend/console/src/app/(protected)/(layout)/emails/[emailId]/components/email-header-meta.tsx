"use client";

import { formatRelativeTime } from "@fe/console/lib/format";
import { cn } from "@reloop/ui/cn";
import { emailStatusTone } from "@reloop/ui/email-status";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import type { ReactElement } from "react";
import type { EmailDetailData } from "../types";

/** Line under the detail title: status, organization, sent time. */
export function EmailHeaderMeta({
	email,
	isLoading,
}: {
	email: EmailDetailData | undefined;
	isLoading: boolean;
}): ReactElement | null {
	if (isLoading && !email) {
		return <Skeleton className="h-4 w-56 max-w-full rounded-md" />;
	}
	if (!email) return null;

	const tone = emailStatusTone(email.status);
	return (
		<>
			<span
				className={cn(
					"inline-flex items-center gap-1 font-medium capitalize",
					tone.text,
				)}
			>
				<Icon name={tone.icon} className="h-3.5 w-3.5 shrink-0" />
				{email.status}
			</span>
			<span className="text-text-soft-400">·</span>
			<Link
				href={`/organizations/${email.organizationId}`}
				className="truncate underline decoration-dotted underline-offset-2 transition-colors hover:text-text-strong-950"
			>
				{email.organizationName || email.organizationId}
			</Link>
			<span className="text-text-soft-400">·</span>
			<span title={String(email.createdAt)}>
				{formatRelativeTime(email.createdAt)}
			</span>
		</>
	);
}
