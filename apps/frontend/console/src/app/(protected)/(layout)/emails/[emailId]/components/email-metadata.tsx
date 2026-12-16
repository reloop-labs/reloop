"use client";

import { CopyIconButton } from "@fe/console/components/kit/copy-icon-button";
import {
	formatBytes,
	formatDateTime,
	formatRecipients,
} from "@fe/console/lib/format";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import type { ReactElement } from "react";
import { formatLongDate, toEmailList } from "../format";
import type { EmailDetailData } from "../types";
import { MetaRow } from "./meta-row";

/** Dashboard-style key/value rows for the email header and ids. */
export function EmailMetadata({
	email,
	isLoading,
}: {
	email: EmailDetailData | undefined;
	isLoading: boolean;
}): ReactElement {
	const toEmails = toEmailList(email?.toEmails);
	const ccEmails = toEmailList(email?.ccEmails);
	const attachmentCount = email?.attachments?.length ?? 0;

	return (
		<section>
			<div className="flex flex-col gap-3.5">
				<MetaRow label="From">
					{isLoading ? (
						<Skeleton className="h-4 w-64 max-w-full rounded-md" />
					) : email?.fromName ? (
						`${email.fromName} <${email.fromEmail}>`
					) : (
						email?.fromEmail
					)}
				</MetaRow>

				<MetaRow label="To">
					{isLoading ? (
						<Skeleton className="h-4 w-48 rounded-md" />
					) : toEmails.length > 0 ? (
						toEmails.map((addr, idx) => (
							<span key={addr}>
								{idx > 0 && ", "}
								<span className="underline decoration-dotted underline-offset-2">
									{addr}
								</span>
							</span>
						))
					) : (
						formatRecipients(email?.toEmails)
					)}
				</MetaRow>

				{ccEmails.length > 0 ? (
					<MetaRow label="Cc">
						{ccEmails.map((addr, idx) => (
							<span key={addr}>
								{idx > 0 && ", "}
								<span className="underline decoration-dotted underline-offset-2">
									{addr}
								</span>
							</span>
						))}
					</MetaRow>
				) : null}

				{email?.replyTo ? (
					<MetaRow label="Reply-To">{email.replyTo}</MetaRow>
				) : null}

				<MetaRow label="Date">
					{isLoading ? (
						<Skeleton className="h-4 w-56 max-w-full rounded-md" />
					) : (
						formatLongDate(email?.createdAt)
					)}
				</MetaRow>

				<MetaRow label="Subject">
					{isLoading ? (
						<Skeleton className="h-4 w-80 max-w-full rounded-md" />
					) : (
						email?.subject || "(no subject)"
					)}
				</MetaRow>

				<MetaRow label="Status">
					{isLoading ? (
						<Skeleton className="h-4 w-24 rounded-md" />
					) : (
						<span className="capitalize">{email?.status}</span>
					)}
				</MetaRow>

				<MetaRow label="Organization">
					{isLoading ? (
						<Skeleton className="h-4 w-32 rounded-md" />
					) : email ? (
						<Link
							href={`/organizations/${email.organizationId}`}
							className="underline decoration-dotted underline-offset-2 transition-colors hover:text-text-sub-600"
						>
							{email.organizationName || email.organizationId}
						</Link>
					) : null}
				</MetaRow>

				{email?.domainName ? (
					<MetaRow label="Domain">{email.domainName}</MetaRow>
				) : null}

				<MetaRow label="Provider">
					{isLoading ? (
						<Skeleton className="h-4 w-24 rounded-md" />
					) : (
						<span className="capitalize">{email?.provider || "-"}</span>
					)}
				</MetaRow>

				<MetaRow label="Size">
					{isLoading ? (
						<Skeleton className="h-4 w-16 rounded-md" />
					) : (
						formatBytes(email?.size || email?.htmlBody?.length || 0)
					)}
				</MetaRow>

				{email?.sentAt ? (
					<MetaRow label="Sent At">{formatDateTime(email.sentAt)}</MetaRow>
				) : null}

				{email?.deliveredAt ? (
					<MetaRow label="Delivered">
						{formatDateTime(email.deliveredAt)}
					</MetaRow>
				) : null}

				{email?.failedAt ? (
					<MetaRow label="Failed At">
						<span className="text-error-base">
							{formatDateTime(email.failedAt)}
						</span>
					</MetaRow>
				) : null}

				<MetaRow label="Message ID">
					{isLoading ? (
						<Skeleton className="h-4 w-72 max-w-full rounded-md" />
					) : email ? (
						<span className="inline-flex max-w-full items-center gap-1.5">
							<span className="truncate font-mono text-[12px]">
								{email.messageId}
							</span>
							<CopyIconButton value={email.messageId} label="Message ID" />
						</span>
					) : null}
				</MetaRow>

				<MetaRow label="Email ID">
					{isLoading ? (
						<Skeleton className="h-4 w-56 max-w-full rounded-md" />
					) : email ? (
						<span className="inline-flex max-w-full items-center gap-1.5">
							<span className="truncate font-mono text-[12px]">{email.id}</span>
							<CopyIconButton value={email.id} label="Email ID" />
						</span>
					) : null}
				</MetaRow>

				{email?.providerMessageId ? (
					<MetaRow label="Provider ID">
						<span className="inline-flex max-w-full items-center gap-1.5">
							<span className="truncate font-mono text-[12px]">
								{email.providerMessageId}
							</span>
							<CopyIconButton
								value={email.providerMessageId}
								label="Provider ID"
							/>
						</span>
					</MetaRow>
				) : null}

				{attachmentCount > 0 ? (
					<MetaRow label="Files">
						<span className="text-text-sub-600">
							{attachmentCount} attachment
							{attachmentCount === 1 ? "" : "s"}
						</span>
					</MetaRow>
				) : null}
			</div>
		</section>
	);
}
