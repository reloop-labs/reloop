import {
	assertMailboxAllowed,
	type MailboxScope,
} from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { db } from "@reloop/db/client";
import { mailbox } from "@reloop/db/schema";
import { and, eq, inArray } from "drizzle-orm";
import { parseMessageId, parseThreadId } from "./ids";

/**
 * Every mail read or write starts here: the mailbox named by an ID must belong
 * to the caller's organization (and the API key's scope) before its address is
 * handed to Dovecot. A mailbox that does not match is reported as not found.
 */

export type MailboxRow = {
	id: string;
	email: string;
	organizationId: string;
	displayName: string | null;
	status: string;
};

const columns = {
	id: true,
	email: true,
	organizationId: true,
	displayName: true,
	status: true,
} as const;

export async function findMailbox(
	organizationId: string,
	mailboxId: string,
	scope: MailboxScope,
): Promise<MailboxRow | null> {
	const row = await db.query.mailbox.findFirst({
		where: and(
			eq(mailbox.id, mailboxId),
			eq(mailbox.organizationId, organizationId),
		),
		columns,
	});
	if (!row) return null;
	assertMailboxAllowed(scope, row.id);
	return row;
}

/** Mailboxes a list endpoint covers: one requested mailbox, or all allowed. */
export async function listMailboxes(
	organizationId: string,
	mailboxIds: string[] | undefined,
): Promise<MailboxRow[]> {
	if (mailboxIds && mailboxIds.length === 0) return [];
	return db.query.mailbox.findMany({
		where: and(
			eq(mailbox.organizationId, organizationId),
			mailboxIds ? inArray(mailbox.id, mailboxIds) : undefined,
		),
		columns,
	});
}

export async function resolveMessage(
	organizationId: string,
	messageId: string,
	scope: MailboxScope,
): Promise<{ mailbox: MailboxRow; guid: string } | null> {
	const ref = parseMessageId(messageId);
	if (!ref) return null;
	const box = await findMailbox(organizationId, ref.mailboxId, scope);
	return box ? { mailbox: box, guid: ref.guid } : null;
}

export async function resolveThread(
	organizationId: string,
	threadId: string,
	scope: MailboxScope,
): Promise<{ mailbox: MailboxRow; root: string } | null> {
	const ref = parseThreadId(threadId);
	if (!ref) return null;
	const box = await findMailbox(organizationId, ref.mailboxId, scope);
	return box ? { mailbox: box, root: ref.root } : null;
}
