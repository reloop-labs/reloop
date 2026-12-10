import { redis } from "@be/contacts/utils/loader";
import { createError } from "evlog";
import { useLogger } from "evlog/elysia";
import { verifyToken } from "../token.utils";
import {
	unenrollAllChannels,
	unsubscribeMainList,
} from "../unsubscribe.helpers";
import {
	type CounterStore,
	contactBudgetSpent,
	invalidTokenLimited,
} from "./one-click.limits";

/**
 * RFC 8058 one-click unsubscribe.
 *
 * Gmail/Yahoo POST to the `List-Unsubscribe` URL with body
 * `List-Unsubscribe=One-Click`. No auth — the signed token is the credential.
 * Always idempotent: already-unsubscribed contacts still return success.
 *
 * Matches the preference-center "unsubscribe all" action: main list plus
 * every channel enrollment.
 */
export async function oneClickUnsubscribeController({
	token,
	ip,
	store = redis,
}: {
	token: string;
	ip: string | undefined;
	store?: CounterStore;
}): Promise<{ success: true }> {
	const log = useLogger();
	log.info("Processing one-click unsubscribe");

	// Expired but correctly signed tokens still unsubscribe: the link in an
	// old email has to keep working, and opting out is always safe.
	const payload = await verifyToken(token, { allowExpired: true });
	if (!payload) {
		if (await invalidTokenLimited(store, ip)) {
			throw createError({
				status: 429,
				message: "Too many requests",
				why: "Too many invalid unsubscribe tokens from this client.",
				fix: "Use the unsubscribe link exactly as it appears in the email.",
			});
		}
		// 400, not 401: the shared API limiter locks an IP out of the whole
		// service after repeated 401s, and mailbox providers share IPs, so a
		// few bad tokens must not block everyone else's valid unsubscribes.
		throw createError({
			status: 400,
			message: "Invalid unsubscribe token",
			why: "The unsubscribe token's signature did not verify.",
			fix: "Use the unsubscribe link exactly as it appears in the email.",
		});
	}

	const { contactId, organizationId } = payload;

	// Bounded work per contact, never a rejection: a replayed or retried
	// token past the budget was already processed by the earlier requests.
	if (await contactBudgetSpent(store, organizationId, contactId)) {
		log.info("One-click unsubscribe repeated; already processed", {
			contactId,
		});
		return { success: true };
	}

	const main = await unsubscribeMainList({ contactId, organizationId });
	// Token is opaque — don't reveal whether the contact exists.
	// Return success so providers don't retry a dead URL.
	if (!main.found) {
		log.info("One-click unsubscribe for unknown contact (suppressed)");
		return { success: true };
	}

	await unenrollAllChannels({ contactId, organizationId });

	log.info("One-click unsubscribe completed", { contactId });

	return { success: true };
}
