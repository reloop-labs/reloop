import { ContactErrors } from "@be/contacts/error/contacts.error-response";
import { normalizeEmail } from "@be/contacts/utils/email";
import type { DatabaseInstance } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { and, eq } from "drizzle-orm";
import { useLogger } from "evlog/elysia";

export async function checkExistingContact_step1({
	email,
	organizationId,
	db,
}: {
	email: string;
	organizationId: string;
	db: DatabaseInstance;
}) {
	const log = useLogger();

	const rows = await db
		.select()
		.from(schema.contact)
		.where(
			and(
				eq(schema.contact.email, normalizeEmail(email)),
				eq(schema.contact.organizationId, organizationId),
			),
		)
		.limit(2);

	const activeContact = rows.find((r) => r.deletedAt === null) ?? null;
	const softDeletedContact = rows.find((r) => r.deletedAt !== null) ?? null;

	if (activeContact) {
		log.warn("Contact already exists in this organization");
		throw ContactErrors.contactAlreadyExists(email);
	}

	return { softDeletedContact };
}
