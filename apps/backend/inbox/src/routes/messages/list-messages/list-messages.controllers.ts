import { listMessages } from "@reloop/be-inbox/lib/mailstore/service";

export async function getMessagesController(
	organizationId: string,
	mailboxId?: string,
	limit = 100,
	offset = 0,
	q?: string,
	isSpam?: boolean,
	/** Restricts to these mailboxes (API key scope). undefined = no restriction. */
	mailboxIds?: string[],
) {
	return listMessages(
		organizationId,
		mailboxIds ?? (mailboxId ? [mailboxId] : undefined),
		{ q, isSpam, limit, offset },
	);
}
