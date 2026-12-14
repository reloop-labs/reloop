import {
	forwardedFor,
	getContactsPreferencesUrl,
} from "@reloop/links/lib/contacts-api";
import { headers } from "next/headers";

/**
 * Server-only: POST main-list unsubscribe to the contacts service.
 * Browser traffic stays on `/preferences/unsubscribe/:token`.
 */
export async function postMainListUnsubscribe(token: string): Promise<boolean> {
	const visitor = forwardedFor(await headers());
	try {
		const res = await fetch(getContactsPreferencesUrl("unsubscribe"), {
			method: "POST",
			cache: "no-store",
			headers: { "Content-Type": "application/json", ...visitor },
			body: JSON.stringify({ token }),
		});
		return res.ok;
	} catch {
		return false;
	}
}
