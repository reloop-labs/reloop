import {
	ContactErrors,
	isAppError,
} from "@be/contacts/error/contacts.error-response";
import type { ContactModel } from "@be/contacts/model/contact.model";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import { CONTACT_DELETE_WEBHOOK_EVENT } from "@reloop/webhook-events";
import { useLogger } from "evlog/elysia";
import { deleteOrTombstoneContact } from "./delete-contact.data";

export async function deleteContactController({
	contactId,
	organizationId,
}: {
	contactId: string;
	organizationId: string;
}): Promise<ContactModel.DeleteResponse | ContactModel.ContactNotFound> {
	const log = useLogger();
	log.info("Deleting contact", { contactId });

	try {
		const deleted = await db.transaction((tx) =>
			deleteOrTombstoneContact(tx, { contactId, organizationId }),
		);

		if (!deleted) {
			log.warn("Contact not found", { contactId, organizationId });
			throw ContactErrors.contactNotFound(contactId);
		}

		log.info("Contact deleted successfully", { contactId });

		await bus
			.publish(BusEvent.CONTACT_DELETED, {
				organizationId,
				contactId: deleted.id,
				email: deleted.email,
				firstName: deleted.firstName,
				lastName: deleted.lastName,
				status: deleted.status,
			})
			.catch((err) => {
				log.error("Failed to publish CONTACT_DELETED", {
					contactId,
					error: err instanceof Error ? err.message : String(err),
				});
			});

		return {
			success: true,
			object: "contact" as const,
			id: deleted.id,
			event: CONTACT_DELETE_WEBHOOK_EVENT.id,
		};
	} catch (error) {
		log.error("Error deleting contact", {
			contactId,
			error: error instanceof Error ? error.message : String(error),
		});
		if (isAppError(error)) {
			throw error;
		}
		throw ContactErrors.databaseError(
			error instanceof Error ? error.message : String(error),
		);
	}
}
