import { inboxConfig } from "@reloop/be-inbox/inbox.config";
import { InboxErrors } from "@reloop/be-inbox/lib/errors";
import {
	createDoveadmClient,
	DoveadmError,
	type DoveadmParams,
} from "@reloop/mailstore/doveadm";
import { log } from "evlog";

/**
 * The inbox service's connection to the Dovecot mail store. Failures become a
 * 503 that does not leak internals; the detail goes to the log.
 *
 * The API key can act on every mailbox: callers resolve the mailbox through
 * ./access first, which checks the organization and API key scope.
 */

export const mailstore = createDoveadmClient({
	url: inboxConfig.DOVEADM_URL,
	apiKey: inboxConfig.DOVEADM_API_KEY,
	imap: {
		servername: inboxConfig.MAILSTORE_IMAP_SERVERNAME,
		// Local Dovecot has a self-signed certificate.
		insecureTls: inboxConfig.NODE_ENV !== "production",
	},
});

export async function doveadm<T = Record<string, string>>(
	command: string,
	params: DoveadmParams,
): Promise<T[]> {
	try {
		return await mailstore.call<T>(command, params);
	} catch (err) {
		if (!(err instanceof DoveadmError)) throw err;
		log.error("mailstore", err.message);
		throw InboxErrors.mailstoreUnavailable("The mail store did not respond");
	}
}
