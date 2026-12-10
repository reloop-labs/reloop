/**
 * Consent and suppression state that must survive a contact being deleted
 * and created again. Unsubscribes, manual blocks and system suppressions
 * (bounces, complaints, full mailboxes) are legal and deliverability
 * records: an API user deleting a contact and re-adding it must not turn
 * them back into "subscribed".
 */

export type ContactStatus = "subscribed" | "unsubscribed" | "blocked";

/** Higher is more restrictive. */
const RESTRICTIVENESS: Record<ContactStatus, number> = {
	subscribed: 0,
	unsubscribed: 1,
	blocked: 2,
};

export function mostRestrictiveStatus(
	a: ContactStatus,
	b: ContactStatus,
): ContactStatus {
	return RESTRICTIVENESS[a] >= RESTRICTIVENESS[b] ? a : b;
}

/**
 * Status for a create that restores a soft-deleted (tombstoned) contact.
 * The request may make the contact more restrictive but never less: going
 * back to "subscribed" is an explicit PATCH status=subscribed, which also
 * records the org's unsuppressedAt override.
 */
export function restoredContactStatus(
	previous: { status: ContactStatus; suppressionReason: string | null },
	requested: ContactStatus | null | undefined,
): ContactStatus {
	// A system suppression always means blocked, whatever the stored status.
	const floor: ContactStatus = previous.suppressionReason
		? "blocked"
		: previous.status;
	return mostRestrictiveStatus(floor, requested ?? "subscribed");
}

/**
 * Whether deleting this contact must keep a tombstone row instead of
 * removing it. Mail's suppression check ignores deletedAt, so a soft-deleted
 * blocked row keeps suppressing, and a later create restores the row (and
 * its state) instead of inserting a fresh "subscribed" one.
 */
export function mustKeepTombstone(
	contact: { status: ContactStatus; suppressionReason: string | null },
	hasUnenrolledChannel: boolean,
): boolean {
	return (
		contact.status !== "subscribed" ||
		contact.suppressionReason !== null ||
		hasUnenrolledChannel
	);
}
