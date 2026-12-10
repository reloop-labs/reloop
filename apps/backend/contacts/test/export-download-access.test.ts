import { describe, expect, test } from "bun:test";
import {
	decideExportDownloadAccess,
	loginRedirectLocation,
	wantsHtml,
} from "@be/contacts/routes/contact/export-contacts/export-download.access";
import type { AuthContext } from "@reloop/auth/middleware";

const ORG = "org_export";
const members = new Set([`u_member:${ORG}`]);
const isMember = async (userId: string, organizationId: string) =>
	members.has(`${userId}:${organizationId}`);

const ctx = (overrides: Partial<AuthContext>): AuthContext => ({
	userId: "u_member",
	organizationId: ORG,
	platformRole: null,
	authType: "session",
	...overrides,
});

const decide = (c: AuthContext | null) =>
	decideExportDownloadAccess({ ctx: c, organizationId: ORG, isMember });

describe("export download access", () => {
	test("signed out (e.g. an incognito window) must sign in", async () => {
		expect(await decide(null)).toBe("login");
	});

	test("a member's session may download, whichever organization is active", async () => {
		expect(await decide(ctx({}))).toBe("allow");
		expect(await decide(ctx({ organizationId: "org_other" }))).toBe("allow");
		expect(await decide(ctx({ organizationId: null }))).toBe("allow");
	});

	test("a non-member's session is refused, even with the export's org active", async () => {
		expect(await decide(ctx({ userId: "u_outsider" }))).toBe("forbidden");
		// e.g. removed from the org while its session still has it active
		expect(
			await decide(ctx({ userId: "u_removed", organizationId: ORG })),
		).toBe("forbidden");
	});

	test("API keys and OAuth tokens must belong to the export's organization", async () => {
		expect(
			await decide(ctx({ authType: "apikey", apiKeyId: "k", userId: "u_x" })),
		).toBe("allow");
		expect(
			await decide(
				ctx({ authType: "apikey", apiKeyId: "k", organizationId: "org_other" }),
			),
		).toBe("forbidden");
		expect(
			await decide(ctx({ authType: "oauth", organizationId: "org_other" })),
		).toBe("forbidden");
	});

	test("browsers are redirected to login and back to the same download", () => {
		expect(wantsHtml("text/html,application/xhtml+xml,*/*;q=0.8")).toBe(true);
		expect(wantsHtml("application/json")).toBe(false);
		expect(wantsHtml(null)).toBe(false);
		expect(
			loginRedirectLocation("/api/contacts/export/download?token=a.b"),
		).toBe(
			"/dashboard/login?redirectTo=%2Fapi%2Fcontacts%2Fexport%2Fdownload%3Ftoken%3Da.b",
		);
	});
});
