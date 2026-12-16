"use client";

import { Callout } from "@fe/console/components/kit/callout";
import { formatDateTime, formatRelativeTime } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import type { ReactElement } from "react";
import type { UserDetail } from "../types";

/** Error callout shown while the user is flagged as suspect (same as the org hub). */
export function SuspectBanner({
	user,
	onEdit,
}: {
	user: UserDetail;
	onEdit: () => void;
}): ReactElement {
	return (
		<Callout
			tone="error"
			icon="shield"
			title={
				<>
					Flagged as suspect ({user.suspectCategory || "spam"}) ·{" "}
					{(user.suspectSeverity || "high").toUpperCase()} risk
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
				{user.suspectReason ||
					"Flagged in database for spamming or scamming activity."}
			</p>
			{user.suspectUpdatedAt ? (
				<p className="mt-1 text-[11px] text-text-soft-400">
					Flagged {formatDateTime(user.suspectUpdatedAt)} (
					{formatRelativeTime(user.suspectUpdatedAt)})
				</p>
			) : null}
		</Callout>
	);
}
