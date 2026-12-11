import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { getRawMessage } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function getRawMessageController(
	id: string,
	organizationId: string,
) {
	return getRawMessage(organizationId, UNRESTRICTED_MAILBOX_SCOPE, id);
}
