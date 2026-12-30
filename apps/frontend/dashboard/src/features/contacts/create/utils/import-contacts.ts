import type { ParsedContact } from "./csv-parser";

/** The most `/import` takes (`MAX_CONTACTS_PER_IMPORT` in be-contacts). */
export const CONTACTS_PER_REQUEST = 200;
const MAX_RETRIES = 5;

export interface ImportResult {
	created: number;
	/** Existing contacts that the import unsubscribed. */
	updated: number;
	/** Existing contacts that were left as they are. */
	skipped: number;
	failed: number;
	firstError?: string;
}

interface ImportResponse extends Omit<ImportResult, "firstError"> {
	errors: Array<{ index: number; message: string }>;
}

interface ImportOptions {
	groupIds?: string[];
	onProgress?: (processed: number) => void;
	request?: typeof fetch;
	wait?: (ms: number) => Promise<void>;
}

/**
 * Imports contacts in as few requests as possible, waiting when the API's rate
 * limit asks for it. Throws if a request fails; importing the same contacts
 * again is safe, since those that exist are skipped.
 */
export async function importContacts(
	contacts: ParsedContact[],
	{
		groupIds = [],
		onProgress,
		request = fetch,
		wait = (ms) => new Promise((resolve) => setTimeout(resolve, ms)),
	}: ImportOptions = {},
): Promise<ImportResult> {
	const total: ImportResult = { created: 0, updated: 0, skipped: 0, failed: 0 };

	for (let i = 0; i < contacts.length; i += CONTACTS_PER_REQUEST) {
		const batch = contacts.slice(i, i + CONTACTS_PER_REQUEST);
		const send = () =>
			request("/api/contacts/v1/import", {
				method: "POST",
				headers: { "Content-Type": "application/json" },
				body: JSON.stringify({
					contacts: batch.map((contact) => ({ ...contact, groupIds })),
				}),
			});

		let response = await send();
		for (let n = 0; response.status === 429 && n < MAX_RETRIES; n++) {
			const seconds = Number(response.headers.get("retry-after")) || 10;
			await wait(seconds * 1000);
			response = await send();
		}
		if (!response.ok) {
			const error = await response.json().catch(() => null);
			throw new Error(error?.message ?? `Request failed (${response.status})`);
		}

		const result = (await response.json()) as ImportResponse;
		total.created += result.created;
		total.updated += result.updated;
		total.skipped += result.skipped;
		total.failed += result.failed;
		const [error] = result.errors;
		if (error && !total.firstError) {
			total.firstError = `${batch[error.index]?.email}: ${error.message}`;
		}
		onProgress?.(i + batch.length);
	}

	return total;
}
