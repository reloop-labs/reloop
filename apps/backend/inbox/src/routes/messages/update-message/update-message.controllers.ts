import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { toThreadId } from "@reloop/be-inbox/lib/mailstore/ids";
import {
	type MessagePatch,
	updateMessage,
} from "@reloop/be-inbox/lib/mailstore/service";
import { log } from "evlog";
import { broadcastToOrg } from "../../../rooms/inbox.rooms";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function updateMessageController(
	id: string,
	organizationId: string,
	updates: MessagePatch,
) {
	const changes = Object.fromEntries(
		Object.entries(updates).filter(([, value]) => value !== undefined),
	) as MessagePatch;
	if (Object.keys(changes).length === 0) {
		return { success: true, id, message: "No changes" };
	}

	const { box, message } = await updateMessage(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		id,
		changes,
	);
	const data = {
		...changes,
		...(changes.isSpam !== undefined
			? { status: changes.isSpam ? "spam" : "received" }
			: {}),
	};
	try {
		broadcastToOrg(
			organizationId,
			{
				type: "message_updated",
				data: { id, threadId: toThreadId(box.id, message.root), ...data },
			},
			box.id,
		);
	} catch {
		// Non-blocking broadcast
	}

	log.info("inbox", `Updated message ${id}: ${JSON.stringify(data)}`);
	return { success: true, id, ...data };
}
