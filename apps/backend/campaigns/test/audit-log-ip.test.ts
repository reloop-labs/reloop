import { afterAll, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { bus } from "@reloop/bus";
import { auditLogHook } from "../src/utils/audit-log";

// The audit entry is published, never sent: capture it instead.
const publish = spyOn(bus, "publish").mockResolvedValue(undefined);
afterAll(() => publish.mockRestore());
beforeEach(() => publish.mockClear());

const server = { requestIP: () => ({ address: "10.0.0.9" }) };

async function auditedIp(
	headers: Record<string, string>,
): Promise<{ ip?: string; detailsIp?: string }> {
	await auditLogHook({ resourceType: "campaign", action: "created" })({
		response: { id: "x_1" },
		set: { status: 200 },
		request: new Request("http://localhost/api/campaigns/v1", { headers }),
		server,
	});
	const payload = publish.mock.calls[0]?.[1] as {
		ip_address?: string;
		requestDetails: { ipAddress?: string };
	};
	return {
		ip: payload.ip_address,
		detailsIp: payload.requestDetails.ipAddress,
	};
}

describe("audit log ip_address", () => {
	test("records the proxy's X-Forwarded-For entry, not the forged one", async () => {
		expect(
			await auditedIp({
				"x-forwarded-for": "6.6.6.6, 203.0.113.7",
				"x-real-ip": "7.7.7.7",
				"cf-connecting-ip": "8.8.8.8",
			}),
		).toEqual({ ip: "203.0.113.7", detailsIp: "203.0.113.7" });
	});

	test("ignores x-real-ip and cf-connecting-ip without a proxy header", async () => {
		expect(
			await auditedIp({
				"x-real-ip": "7.7.7.7",
				"cf-connecting-ip": "8.8.8.8",
			}),
		).toEqual({ ip: "10.0.0.9", detailsIp: "10.0.0.9" });
	});
});
