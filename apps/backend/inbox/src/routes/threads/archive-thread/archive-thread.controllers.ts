import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { threadAction } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function archiveThreadController(
	id: string,
	organizationId: string,
) {
	await threadAction(organizationId, UNRESTRICTED_MAILBOX_SCOPE, id, "archive");
	return { success: true, id, status: "archived" };
}
