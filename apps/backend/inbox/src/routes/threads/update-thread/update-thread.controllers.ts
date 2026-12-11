import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import {
	type ThreadPatch,
	updateThread,
} from "@reloop/be-inbox/lib/mailstore/service";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function updateThreadController(
	id: string,
	organizationId: string,
	updates: ThreadPatch,
) {
	const changes = Object.fromEntries(
		Object.entries(updates).filter(([, value]) => value !== undefined),
	);
	if (Object.keys(changes).length === 0) {
		return { success: true, id, message: "No changes" };
	}
	await updateThread(organizationId, UNRESTRICTED_MAILBOX_SCOPE, id, updates);
	return { success: true, id, ...changes };
}
