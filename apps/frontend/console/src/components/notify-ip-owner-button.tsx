"use client";

import { adminErrorMessage, adminPost } from "@fe/console/lib/admin-api";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import { type ReactElement, useCallback, useState } from "react";
import { toast } from "sonner";

type NotifyOwnerResponse = {
	ownerEmail: string;
	conversationId: string;
	supportMessageSent: boolean;
	emailQueued: boolean;
};

/**
 * Emails the org owner that a dedicated IP is now theirs and posts the same
 * notice in their support chat. Shared by the button and row action menus.
 */
export function useNotifyIpOwner(): {
	notify: (sendingIpId: string) => Promise<void>;
	sendingId: string | null;
} {
	const [sendingId, setSendingId] = useState<string | null>(null);

	const notify = useCallback(async (sendingIpId: string) => {
		setSendingId(sendingIpId);
		try {
			const result = await adminPost<NotifyOwnerResponse>(
				`/sending-ips/${sendingIpId}/notify-owner`,
			);
			if (result.emailQueued) {
				toast.success(
					`Owner notified: email and support message sent to ${result.ownerEmail}`,
				);
			} else {
				toast.warning(
					`Support message sent to ${result.ownerEmail}, but the email couldn't be queued`,
				);
			}
		} catch (error) {
			toast.error(adminErrorMessage(error));
		} finally {
			setSendingId(null);
		}
	}, []);

	return { notify, sendingId };
}

/** One click: notify the owner of an assigned dedicated IP. */
export function NotifyIpOwnerButton({
	sendingIpId,
}: {
	sendingIpId: string;
}): ReactElement {
	const { notify, sendingId } = useNotifyIpOwner();
	const isSending = sendingId === sendingIpId;

	return (
		<Button.Root
			size="xsmall"
			variant="neutral"
			mode="stroke"
			disabled={isSending}
			onClick={() => void notify(sendingIpId)}
			className="gap-1.5 rounded-lg"
		>
			<Icon name="mail-send" className="h-3.5 w-3.5 text-text-sub-600" />
			{isSending ? "Notifying…" : "Notify owner"}
		</Button.Root>
	);
}
