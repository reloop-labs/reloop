"use client";

import { Callout } from "@fe/console/components/kit/callout";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import type { ReactElement } from "react";
import type { OrgDetail } from "../types";

/** Error callout shown while the organization is flagged as suspect. */
export function SuspectBanner({
	data,
	onEdit,
}: {
	data: OrgDetail;
	onEdit: () => void;
}): ReactElement | null {
	if (!data.isSuspect) return null;
	return (
		<Callout
			tone="error"
			icon="shield"
			title={
				<>
					Flagged as suspect ({data.suspectCategory || "spam"}) ·{" "}
					{(data.suspectSeverity || "high").toUpperCase()} risk
				</>
			}
			actions={
				<Button.Root
					type="button"
					variant="error"
					mode="stroke"
					size="xsmall"
					onClick={onEdit}
				>
					Edit suspect status
				</Button.Root>
			}
		>
			<p className="text-text-strong-950">
				{data.suspectReason ||
					"Flagged in database for spamming or scamming activity."}
			</p>
			{data.suspectUpdatedAt ? (
				<p className="mt-1 text-[11px] text-text-soft-400">
					Flagged {formatDateTime(data.suspectUpdatedAt)} (
					{formatRelativeTime(data.suspectUpdatedAt)})
				</p>
			) : null}
		</Callout>
	);
}

/** Warning callout shown while a reputation pause blocks sending. */
export function SendingBlockBanner({
	data,
	onUnblock,
}: {
	data: OrgDetail;
	onUnblock: () => void;
}): ReactElement | null {
	if (!data.sendingBlock) return null;
	return (
		<Callout
			tone="warning"
			icon="pause"
			title={`Sending paused · ${data.sendingBlock.reason.replaceAll("_", " ")}`}
			actions={
				<Button.Root
					type="button"
					variant="neutral"
					mode="stroke"
					size="xsmall"
					onClick={onUnblock}
				>
					Unblock sending
				</Button.Root>
			}
		>
			<p>
				Bounce {(data.sendingBlock.bounceRate * 100).toFixed(2)}% · Complaint{" "}
				{(data.sendingBlock.complaintRate * 100).toFixed(2)}% over 24h. API
				sends are rejected until the cooldown ends.
			</p>
			<p className="mt-1 text-[11px] text-text-soft-400">
				Paused {formatRelativeTime(data.sendingBlock.createdAt)} · expires{" "}
				{formatDateTime(data.sendingBlock.expiresAt)}
			</p>
		</Callout>
	);
}
