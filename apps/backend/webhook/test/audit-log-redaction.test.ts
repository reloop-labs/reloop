/**
 * Audit events travel over NATS and are shown to every org member, so they
 * must not carry the signing secret or custom auth header values.
 */
import { afterAll, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { bus } from "@reloop/bus";
import { auditLogHook, redactAuditPayload } from "../src/utils/audit-log";

const publish = spyOn(bus, "publish").mockResolvedValue(undefined);
afterAll(() => publish.mockRestore());
beforeEach(() => publish.mockClear());

describe("audit log redaction", () => {
	test("strips the secret and custom header values from response and request", async () => {
		await auditLogHook({ resourceType: "webhook", action: "updated" })({
			response: {
				id: "wh_1",
				secret: "whsec_live_secret",
				customHeaders: { "X-Shopify-Access-Token": "shpat_123" },
			},
			set: { status: 200 },
			request: new Request("http://localhost/api/webhook/v1/wh_1"),
			body: {
				secret: "whsec_new_secret",
				customHeaders: { Authorization: "Bearer abc" },
			},
		});
		const payload = JSON.stringify(publish.mock.calls[0]?.[1]);
		expect(payload).not.toContain("whsec_live_secret");
		expect(payload).not.toContain("whsec_new_secret");
		expect(payload).not.toContain("shpat_123");
		expect(payload).not.toContain("Bearer abc");
		// Header names stay so the log still says what changed.
		expect(payload).toContain("X-Shopify-Access-Token");
	});

	test("redacts nested values and leaves other fields alone", () => {
		expect(
			redactAuditPayload({
				name: "n",
				nested: [{ secret: "s", rawBody: "{}" }],
			}),
		).toEqual({
			name: "n",
			nested: [{ secret: "[redacted]", rawBody: "[redacted]" }],
		});
	});
});
