import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { threadAction } from "@reloop/be-inbox/lib/mailstore/service";
import type { ThreadAction } from "@reloop/be-inbox/lib/mailstore/threads";

export type BatchThreadAction = Exclude<ThreadAction, "close" | "reopen">;

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function batchThreadsController(
	organizationId: string,
	ids: string[],
	action: BatchThreadAction,
) {
	const foundIds: string[] = [];
	for (const id of ids) {
		try {
			await threadAction(
				organizationId,
				UNRESTRICTED_MAILBOX_SCOPE,
				id,
				action,
			);
			foundIds.push(id);
		} catch (err) {
			// Unknown threads are skipped, as before; anything else is a real failure.
			if ((err as { status?: number }).status !== 404) throw err;
		}
	}
	return { success: true, ids: foundIds, action };
}
