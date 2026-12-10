import type { ContactStatus } from "@be/contacts/utils/consent";
import { normalizeEmail } from "@be/contacts/utils/email";
import type * as schema from "@reloop/db/schema";

/**
 * Column changes for PATCH /:contact_id. Pure, so the consent rules can be
 * tested without a database.
 */
export function buildContactUpdate(
	existing: { status: ContactStatus; suppressionReason: string | null },
	input: {
		email?: string;
		firstName?: string;
		lastName?: string;
		status?: ContactStatus;
	},
	now: Date = new Date(),
): Partial<typeof schema.contact.$inferInsert> {
	const updateData: Partial<typeof schema.contact.$inferInsert> = {
		updatedAt: now,
	};

	if (input.email !== undefined) {
		// Stored lowercased so mail's suppression lookup and dedup both match.
		updateData.email = normalizeEmail(input.email);
	}
	if (input.firstName !== undefined) {
		updateData.firstName = input.firstName;
	}
	if (input.lastName !== undefined) {
		updateData.lastName = input.lastName;
	}
	if (input.status !== undefined) {
		updateData.status = input.status;
		// Manual resubscribe clears stale auto-suppression so the
		// contact is not treated as suppressed anymore.
		if (input.status === "subscribed") {
			updateData.suppressionReason = null;
			updateData.suppressedAt = null;
			updateData.suppressionNote = null;
			// Org-level override of other orgs' suppression for this address
			// (see step-2b-check-suppressions in the mail service).
			if (existing.status === "blocked" || existing.suppressionReason) {
				updateData.unsuppressedAt = now;
			}
		}
	}
	return updateData;
}
