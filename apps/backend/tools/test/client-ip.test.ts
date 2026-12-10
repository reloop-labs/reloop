import { describe, expect, test } from "bun:test";
import { requestClientIp } from "@be/tools/utils/client-ip";

const server = { requestIP: () => ({ address: "10.0.0.9" }) };

function req(headers: Record<string, string>): Request {
	return new Request("http://localhost/api/tools/v1/deliverability-test", {
		method: "POST",
		headers,
	});
}

describe("requestClientIp (deliverability test, batch health check)", () => {
	test("takes the entry our proxy wrote, not the forged left-most one", () => {
		expect(
			requestClientIp(
				req({ "x-forwarded-for": "6.6.6.6, 203.0.113.7" }),
				server,
				"127.0.0.1",
			),
		).toBe("203.0.113.7");
	});

	test("ignores x-real-ip and cf-connecting-ip", () => {
		const forged = req({
			"x-real-ip": "6.6.6.6",
			"cf-connecting-ip": "7.7.7.7",
		});
		expect(requestClientIp(forged, server, "127.0.0.1")).toBe("10.0.0.9");
		expect(requestClientIp(forged, null, "127.0.0.1")).toBe("127.0.0.1");
	});
});
