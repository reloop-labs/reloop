/**
 * Who may see signing secrets or produce correctly signed events?
 *
 * Anyone holding a webhook's signing secret, or able to make Reloop sign an
 * arbitrary body, can send requests the customer's endpoint will accept as
 * genuine. So revealing/rotating the secret and the trigger, sign, test-send
 * and replay endpoints are limited to:
 * - dashboard/OAuth users whose organization role includes owner or admin,
 * - API keys without address restrictions (api_key_scope rows),
 * - internal service calls.
 * Plain members and restricted keys can still manage and inspect webhooks.
 */
import { loadApiKeyScope } from "@reloop/db/api-key-scope";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { WebhookErrors } from "@reloop/webhook/error/webhook.error-response";
import { and, eq } from "drizzle-orm";

export type WebhookActor = {
	authType: string;
	userId: string;
	organizationId: string;
	apiKeyId?: string;
};

export type PrivilegeLookups = {
	/** The member's role string in the organization (may be "member,admin"), or null. */
	memberRole(userId: string, organizationId: string): Promise<string | null>;
	/** True when the key has address restrictions. */
	apiKeyRestricted(apiKeyId: string): Promise<boolean>;
};

const ADMIN_ROLES = new Set(["owner", "admin"]);

/** Better Auth stores multiple roles comma-separated. */
export function roleIsOwnerOrAdmin(role: string | null | undefined): boolean {
	if (!role) return false;
	return role.split(",").some((part) => ADMIN_ROLES.has(part.trim()));
}

const dbLookups: PrivilegeLookups = {
	async memberRole(userId, organizationId) {
		const row = await db.query.member.findFirst({
			where: and(
				eq(schema.member.userId, userId),
				eq(schema.member.organizationId, organizationId),
			),
			columns: { role: true },
		});
		return row?.role ?? null;
	},
	async apiKeyRestricted(apiKeyId) {
		return (await loadApiKeyScope(apiKeyId)).restricted;
	},
};

export async function isPrivilegedWebhookActor(
	actor: WebhookActor,
	lookups: PrivilegeLookups = dbLookups,
): Promise<boolean> {
	switch (actor.authType) {
		case "internal":
			return true;
		case "apikey":
			// Fail closed: an API-key request without a key id is never privileged.
			if (!actor.apiKeyId) return false;
			return !(await lookups.apiKeyRestricted(actor.apiKeyId));
		case "session":
		case "oauth":
			return roleIsOwnerOrAdmin(
				await lookups.memberRole(actor.userId, actor.organizationId),
			);
		default:
			return false;
	}
}

/** Throws 403 unless the actor may handle signing secrets / signed events. */
export async function requirePrivilegedWebhookActor(
	actor: WebhookActor,
	action: string,
	lookups: PrivilegeLookups = dbLookups,
): Promise<void> {
	if (!(await isPrivilegedWebhookActor(actor, lookups))) {
		throw WebhookErrors.forbidden(action);
	}
}
