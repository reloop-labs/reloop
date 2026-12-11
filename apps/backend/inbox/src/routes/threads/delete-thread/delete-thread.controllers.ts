import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { removeThread } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function deleteThreadController(
	id: string,
	organizationId: string,
) {
	await removeThread(organizationId, UNRESTRICTED_MAILBOX_SCOPE, id);
	return { success: true };
}
