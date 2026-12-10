import { mustKeepTombstone } from "@be/contacts/utils/consent";
import type { DatabaseInstance } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, eq, isNull, ne } from "drizzle-orm";

/**
 * Deletes a contact, or keeps a tombstone when it carries an opt-out or a
 * suppression (see {@link mustKeepTombstone}). Returns the contact as it was
 * before deletion, or undefined when it does not exist in the organization.
 * Run inside a transaction: the row is locked while its state is read.
 */
export async function deleteOrTombstoneContact(
	tx: DatabaseInstance,
	{ contactId, organizationId }: { contactId: string; organizationId: string },
) {
	const [existing] = await tx
		.select({
			id: schema.contact.id,
			email: schema.contact.email,
			firstName: schema.contact.firstName,
			lastName: schema.contact.lastName,
			status: schema.contact.status,
			suppressionReason: schema.contact.suppressionReason,
		})
		.from(schema.contact)
		.where(
			and(
				eq(schema.contact.id, contactId),
				eq(schema.contact.organizationId, organizationId),
				isNull(schema.contact.deletedAt),
			),
		)
		.for("update")
		.limit(1);
	if (!existing) return undefined;

	const [unenrolled] = await tx
		.select({ id: schema.channelSubscription.id })
		.from(schema.channelSubscription)
		.where(
			and(
				eq(schema.channelSubscription.contactId, existing.id),
				eq(schema.channelSubscription.organizationId, organizationId),
				eq(schema.channelSubscription.status, "unenrolled"),
			),
		)
		.limit(1);

	if (!mustKeepTombstone(existing, Boolean(unenrolled))) {
		await tx.delete(schema.contact).where(eq(schema.contact.id, existing.id));
		return existing;
	}

	// Opted-out or suppressed: keep a tombstone (email + consent state
	// only) so mail keeps suppressing it and a later create restores
	// the opt-out instead of starting over as "subscribed". Everything
	// else the org stored about the person is removed.
	await tx
		.delete(schema.contactPropertyValue)
		.where(eq(schema.contactPropertyValue.contactId, existing.id));
	await tx
		.delete(schema.contactGroup)
		.where(eq(schema.contactGroup.contactId, existing.id));
	await tx
		.delete(schema.channelSubscription)
		.where(
			and(
				eq(schema.channelSubscription.contactId, existing.id),
				ne(schema.channelSubscription.status, "unenrolled"),
			),
		);
	const now = new Date();
	await tx
		.update(schema.contact)
		.set({ deletedAt: now, firstName: null, lastName: null, updatedAt: now })
		.where(eq(schema.contact.id, existing.id));
	return existing;
}
