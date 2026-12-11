import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { getThread } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function getThreadController(
	threadId: string,
	organizationId: string,
) {
	return getThread(organizationId, UNRESTRICTED_MAILBOX_SCOPE, threadId);
}
