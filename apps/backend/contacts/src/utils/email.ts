/**
 * Canonical form of a contact address: trimmed and lowercased.
 *
 * Every write path stores this form because mail's send-time suppression
 * check (step-2b-check-suppressions) and the campaign audience resolver look
 * addresses up lowercased. A block or bounce stored as `Bob@X.com` would
 * otherwise never suppress a send to `bob@x.com`, and the unique
 * (email, organization_id) constraint would let both spellings coexist.
 */
export function normalizeEmail(email: string): string {
	return email.trim().toLowerCase();
}

/** Normalizes a recipient list from an event, dropping non-strings and blanks. */
export function normalizeEmailList(list: readonly unknown[]): string[] {
	return list
		.filter((e): e is string => typeof e === "string")
		.map(normalizeEmail)
		.filter((e) => e.length > 0);
}
