import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { getMessages } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function batchGetMessagesController(
	organizationId: string,
	ids: string[],
) {
	return getMessages(organizationId, UNRESTRICTED_MAILBOX_SCOPE, ids);
}
