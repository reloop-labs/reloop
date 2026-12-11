import { listThreads } from "@reloop/be-inbox/lib/mailstore/service";

export type ThreadListFilter = "primary" | "alerts" | "person" | "tag";

export async function getThreadsController(
	organizationId: string,
	mailboxId?: string,
	limit = 50,
	offset = 0,
	folder?: string,
	q?: string,
	isPinned?: boolean,
	filter?: ThreadListFilter,
	/** Restricts to these mailboxes (API key scope). undefined = no restriction. */
	mailboxIds?: string[],
) {
	return listThreads(
		organizationId,
		mailboxIds ?? (mailboxId ? [mailboxId] : undefined),
		{ folder, q, isPinned, filter, limit, offset },
	);
}
