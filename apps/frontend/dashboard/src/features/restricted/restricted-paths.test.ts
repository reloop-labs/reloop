import { describe, expect, it } from "vitest";
import {
	isAllowedWhileRestricted,
	normalizeDashboardPath,
} from "./restricted-paths";

describe("normalizeDashboardPath", () => {
	it("strips the base path, query and trailing slash", () => {
		expect(normalizeDashboardPath("/dashboard/help/")).toBe("/help");
		expect(normalizeDashboardPath("/dashboard")).toBe("/");
		expect(normalizeDashboardPath("/settings/billing?x=1")).toBe(
			"/settings/billing",
		);
		expect(normalizeDashboardPath(null)).toBe("/");
	});

	it("does not strip a segment that only starts with dashboard", () => {
		expect(normalizeDashboardPath("/dashboards")).toBe("/dashboards");
	});
});

describe("isAllowedWhileRestricted", () => {
	it("allows help, the restricted screen, billing and profile", () => {
		expect(isAllowedWhileRestricted("/help")).toBe(true);
		expect(isAllowedWhileRestricted("/restricted")).toBe(true);
		expect(isAllowedWhileRestricted("/settings/billing")).toBe(true);
		expect(isAllowedWhileRestricted("/settings/billing/plans")).toBe(true);
		expect(isAllowedWhileRestricted("/settings/profile")).toBe(true);
		expect(isAllowedWhileRestricted("/dashboard/help")).toBe(true);
	});

	it("blocks everything else", () => {
		expect(isAllowedWhileRestricted("/")).toBe(false);
		expect(isAllowedWhileRestricted("/emails")).toBe(false);
		expect(isAllowedWhileRestricted("/domain")).toBe(false);
		expect(isAllowedWhileRestricted("/api-keys")).toBe(false);
		expect(isAllowedWhileRestricted("/settings")).toBe(false);
		expect(isAllowedWhileRestricted("/settings/teams")).toBe(false);
		expect(isAllowedWhileRestricted("/settings/billingx")).toBe(false);
		expect(isAllowedWhileRestricted("/settings/profile/x")).toBe(false);
		expect(isAllowedWhileRestricted("/helpdesk")).toBe(false);
		expect(isAllowedWhileRestricted("/templates/abc")).toBe(false);
	});
});
