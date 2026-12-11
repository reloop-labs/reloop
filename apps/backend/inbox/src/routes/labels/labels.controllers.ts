import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { findMailbox } from "@reloop/be-inbox/lib/mailstore/access";
import {
	parseMessageId,
	parseThreadId,
} from "@reloop/be-inbox/lib/mailstore/ids";
import {
	clearLabel,
	setThreadLabel,
	threadIdsWithLabel,
	threadLabelIds,
} from "@reloop/be-inbox/lib/mailstore/service";
import { db } from "@reloop/db/client";
import { emailLabel, mailbox } from "@reloop/db/schema";
import { and, eq, inArray } from "drizzle-orm";
import { createError } from "evlog";
import { useLogger } from "evlog/elysia";

export async function listLabelsController(
	organizationId: string,
	mailboxId?: string,
) {
	const conditions = [eq(emailLabel.organizationId, organizationId)];
	if (mailboxId) {
		conditions.push(eq(emailLabel.mailboxId, mailboxId));
	}

	return db.query.emailLabel.findMany({
		where: and(...conditions),
		orderBy: (l, { asc }) => [asc(l.name)],
	});
}

export async function createLabelController(
	organizationId: string,
	input: { mailboxId: string; name: string; color?: string },
) {
	const log = useLogger();

	const mb = await db.query.mailbox.findFirst({
		where: and(
			eq(mailbox.id, input.mailboxId),
			eq(mailbox.organizationId, organizationId),
		),
	});

	if (!mb) {
		throw createError({
			status: 404,
			message: "Mailbox not found",
			why: `Mailbox ${input.mailboxId} was not found`,
			fix: "Verify the mailbox ID",
		});
	}

	const [label] = await db
		.insert(emailLabel)
		.values({
			mailboxId: input.mailboxId,
			organizationId,
			name: input.name.trim(),
			color: input.color || "default",
		})
		.returning();

	if (!label) {
		throw createError({
			status: 500,
			message: "Failed to create label",
			why: "Insert returned no row",
			fix: "Retry the request",
		});
	}

	log.info(`[LABEL] Created label ${label.id}`);
	return label;
}

export async function updateLabelController(
	id: string,
	organizationId: string,
	updates: { name?: string; color?: string },
) {
	const log = useLogger();

	const existing = await db.query.emailLabel.findFirst({
		where: and(
			eq(emailLabel.id, id),
			eq(emailLabel.organizationId, organizationId),
		),
	});

	if (!existing) {
		throw createError({
			status: 404,
			message: "Label not found",
			why: `Label ${id} was not found`,
			fix: "Verify the label ID",
		});
	}

	const [updated] = await db
		.update(emailLabel)
		.set({
			...(updates.name !== undefined ? { name: updates.name.trim() } : {}),
			...(updates.color !== undefined ? { color: updates.color } : {}),
		})
		.where(eq(emailLabel.id, id))
		.returning();

	if (!updated) {
		throw createError({
			status: 500,
			message: "Failed to update label",
			why: "Update returned no row",
			fix: "Retry the request",
		});
	}

	log.info(`[LABEL] Updated label ${id}`);
	return updated;
}

export async function deleteLabelController(
	id: string,
	organizationId: string,
) {
	const log = useLogger();

	const existing = await db.query.emailLabel.findFirst({
		where: and(
			eq(emailLabel.id, id),
			eq(emailLabel.organizationId, organizationId),
		),
	});

	if (!existing) {
		throw createError({
			status: 404,
			message: "Label not found",
			why: `Label ${id} was not found`,
			fix: "Verify the label ID",
		});
	}

	if (existing.mailboxId) {
		const box = await findMailbox(
			organizationId,
			existing.mailboxId,
			UNRESTRICTED_MAILBOX_SCOPE,
		);
		if (box) await clearLabel(box, id);
	}
	await db.delete(emailLabel).where(eq(emailLabel.id, id));
	log.info(`[LABEL] Deleted label ${id}`);
	return { success: true, id };
}

async function findLabel(organizationId: string, labelId: string) {
	const label = await db.query.emailLabel.findFirst({
		where: and(
			eq(emailLabel.id, labelId),
			eq(emailLabel.organizationId, organizationId),
		),
	});
	if (!label) {
		throw createError({
			status: 404,
			message: "Label not found",
			why: `Label ${labelId} was not found`,
			fix: "Verify the label ID",
		});
	}
	return label;
}

// Assignments are IMAP keywords on the conversation's messages in Dovecot
// ($Label_<id>), so mail apps see them as tags too. Routes check the API key
// scope; the mail store checks the organization.
export async function assignLabelController(
	organizationId: string,
	threadId: string,
	labelId: string,
) {
	const log = useLogger();
	const label = await findLabel(organizationId, labelId);
	const ref = parseThreadId(threadId) ?? parseMessageId(threadId);
	if (label.mailboxId && ref && label.mailboxId !== ref.mailboxId) {
		throw createError({
			status: 400,
			message: "Label belongs to another inbox",
			why: `Label ${labelId} is for a different inbox than thread ${threadId}`,
			fix: "Use a label created for this thread's inbox",
		});
	}
	await setThreadLabel(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		threadId,
		labelId,
		true,
	);
	log.info(`[LABEL] Assigned ${labelId} to thread ${threadId}`);
	return { success: true, threadId, labelId };
}

export async function unassignLabelController(
	organizationId: string,
	threadId: string,
	labelId: string,
) {
	const log = useLogger();
	await setThreadLabel(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		threadId,
		labelId,
		false,
	);
	log.info(`[LABEL] Unassigned ${labelId} from thread ${threadId}`);
	return { success: true, threadId, labelId };
}

export async function listThreadLabelsController(
	organizationId: string,
	threadId: string,
) {
	const { labelIds } = await threadLabelIds(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		threadId,
	);
	if (labelIds.length === 0) return [];
	return db.query.emailLabel.findMany({
		where: and(
			eq(emailLabel.organizationId, organizationId),
			inArray(emailLabel.id, labelIds),
		),
	});
}

export async function listLabelThreadIdsController(
	organizationId: string,
	labelId: string,
) {
	const label = await findLabel(organizationId, labelId);
	if (!label.mailboxId) return { threadIds: [] };
	const box = await findMailbox(
		organizationId,
		label.mailboxId,
		UNRESTRICTED_MAILBOX_SCOPE,
	);
	return { threadIds: box ? await threadIdsWithLabel(box, labelId) : [] };
}
