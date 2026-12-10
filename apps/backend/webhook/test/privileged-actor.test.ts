/**
 * Only owners/admins, unrestricted API keys and internal calls may see
 * signing secrets or make Reloop sign arbitrary events.
 */
import { describe, expect, test } from "bun:test";
import {
	isPrivilegedWebhookActor,
	type PrivilegeLookups,
	requirePrivilegedWebhookActor,
	roleIsOwnerOrAdmin,
} from "../src/utils/privileged-actor";

const lookups = (
	roles: Record<string, string>,
	restrictedKeys: string[] = [],
): PrivilegeLookups => ({
	memberRole: async (userId) => roles[userId] ?? null,
	apiKeyRestricted: async (keyId) => restrictedKeys.includes(keyId),
});

const org = "org_1";

describe("roleIsOwnerOrAdmin", () => {
	test("handles comma-separated roles", () => {
		expect(roleIsOwnerOrAdmin("owner")).toBe(true);
		expect(roleIsOwnerOrAdmin("member, admin")).toBe(true);
		expect(roleIsOwnerOrAdmin("member")).toBe(false);
		expect(roleIsOwnerOrAdmin("administrator")).toBe(false);
		expect(roleIsOwnerOrAdmin(null)).toBe(false);
	});
});

describe("isPrivilegedWebhookActor", () => {
	const l = lookups(
		{ u_owner: "owner", u_admin: "admin", u_member: "member" },
		["key_restricted"],
	);
	const session = (userId: string) => ({
		authType: "session",
		userId,
		organizationId: org,
	});

	test("session owners and admins are privileged; members are not", async () => {
		expect(await isPrivilegedWebhookActor(session("u_owner"), l)).toBe(true);
		expect(await isPrivilegedWebhookActor(session("u_admin"), l)).toBe(true);
		expect(await isPrivilegedWebhookActor(session("u_member"), l)).toBe(false);
		expect(await isPrivilegedWebhookActor(session("u_stranger"), l)).toBe(
			false,
		);
	});

	test("restricted API keys are not privileged, even if an owner created them", async () => {
		const key = (apiKeyId?: string) => ({
			authType: "apikey",
			userId: "u_owner",
			organizationId: org,
			apiKeyId,
		});
		expect(await isPrivilegedWebhookActor(key("key_full"), l)).toBe(true);
		expect(await isPrivilegedWebhookActor(key("key_restricted"), l)).toBe(
			false,
		);
		expect(await isPrivilegedWebhookActor(key(undefined), l)).toBe(false);
	});

	test("unknown auth types fail closed", async () => {
		expect(
			await isPrivilegedWebhookActor(
				{ authType: "mystery", userId: "u_owner", organizationId: org },
				l,
			),
		).toBe(false);
	});

	test("requirePrivilegedWebhookActor throws 403", async () => {
		await expect(
			requirePrivilegedWebhookActor(session("u_member"), "sign test events", l),
		).rejects.toMatchObject({ status: 403 });
	});
});
