import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { threadAction } from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function toggleThreadStarController(
	id: string,
	organizationId: string,
	isStarred: boolean,
) {
	await threadAction(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		id,
		isStarred ? "star" : "unstar",
	);
	return { success: true, id, isStarred };
}
