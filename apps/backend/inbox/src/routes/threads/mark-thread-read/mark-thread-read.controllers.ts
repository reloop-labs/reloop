import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { threadAction } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function markThreadReadController(
	threadId: string,
	organizationId: string,
	isRead: boolean,
) {
	await threadAction(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		threadId,
		isRead ? "read" : "unread",
	);
	return { success: true, id: threadId, isRead };
}
