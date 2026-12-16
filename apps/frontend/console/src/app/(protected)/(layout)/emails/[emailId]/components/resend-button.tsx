"use client";

import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import * as Tooltip from "@reloop/ui/tooltip";

export function ResendButton({
	hasAttachments,
	onClick,
}: {
	hasAttachments: boolean;
	onClick: () => void;
}): React.JSX.Element {
	const button = (
		<Button.Root
			variant="neutral"
			mode="stroke"
			size="small"
			disabled={hasAttachments}
			onClick={onClick}
			className="gap-1.5 rounded-xl"
		>
			<Icon name="rotate-cw" className="h-4 w-4 text-text-sub-600" />
			Resend
		</Button.Root>
	);
	if (!hasAttachments) return button;

	// Disabled buttons don't fire pointer events, so the wrapper is the trigger.
	return (
		<Tooltip.Root delayDuration={0}>
			<Tooltip.Trigger asChild>
				<span className="inline-flex cursor-not-allowed">{button}</span>
			</Tooltip.Trigger>
			<Tooltip.Content
				side="bottom"
				variant="light"
				className="max-w-[240px] text-xs"
			>
				This email has attachments. Resending would send it without them, so ask
				the sender to send it again instead.
			</Tooltip.Content>
		</Tooltip.Root>
	);
}
