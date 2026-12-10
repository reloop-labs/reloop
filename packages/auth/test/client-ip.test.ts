import { describe, expect, test } from "bun:test";
import {
	type ClientIpPolicy,
	clientIp,
	clientIpPolicyFromEnv,
	DEFAULT_CLIENT_IP_POLICY,
	parseIp,
} from "@reloop/auth/middleware";

const PEER = "10.0.0.9";

function resolve(
	policy: ClientIpPolicy,
	pairs: [string, string][],
	peer: string | undefined = PEER,
): string | undefined {
	const headers = new Headers();
	for (const [name, value] of pairs) headers.append(name, value);
	return clientIp(headers, peer, policy);
}

describe("clientIp", () => {
	const policy = DEFAULT_CLIENT_IP_POLICY;

	test("takes the entry our proxy added", () => {
		// The client wrote 6.6.6.6; the proxy appended the real address.
		expect(resolve(policy, [["x-forwarded-for", "6.6.6.6, 203.0.113.7"]])).toBe(
			"203.0.113.7",
		);
		expect(resolve(policy, [["x-forwarded-for", "203.0.113.7"]])).toBe(
			"203.0.113.7",
		);
		expect(
			resolve(policy, [
				["x-forwarded-for", "6.6.6.6"],
				["x-forwarded-for", "203.0.113.7"],
			]),
		).toBe("203.0.113.7");
	});

	test("counts hops from the right", () => {
		const two = { ...policy, trustedProxyHops: 2 };
		expect(
			resolve(two, [["x-forwarded-for", "6.6.6.6, 203.0.113.7, 10.0.0.2"]]),
		).toBe("203.0.113.7");
		expect(resolve(two, [["x-forwarded-for", "203.0.113.7"]])).toBe(
			"203.0.113.7",
		);
		const none = { ...policy, trustedProxyHops: 0 };
		expect(resolve(none, [["x-forwarded-for", "203.0.113.7"]])).toBe(PEER);
	});

	test("ignores client-controlled headers by default", () => {
		expect(
			resolve(policy, [
				["cf-connecting-ip", "6.6.6.6"],
				["x-real-ip", "7.7.7.7"],
				["true-client-ip", "8.8.8.8"],
			]),
		).toBe(PEER);
		expect(clientIp(new Headers(), undefined, policy)).toBeUndefined();
	});

	test("trusts Cloudflare only when enabled", () => {
		const cloudflare = { ...policy, trustCloudflare: true };
		const sent: [string, string][] = [
			["cf-connecting-ip", "198.51.100.4"],
			["x-forwarded-for", "203.0.113.7"],
		];
		expect(resolve(cloudflare, sent)).toBe("198.51.100.4");
		expect(resolve(policy, sent)).toBe("203.0.113.7");
		expect(
			resolve(cloudflare, [
				["cf-connecting-ip", "nope"],
				["x-forwarded-for", "203.0.113.7"],
			]),
		).toBe("203.0.113.7");
	});

	test("falls back to the peer on garbage", () => {
		for (const bad of [
			"",
			"unknown",
			"1.2.3.4, ",
			"fe80::1%eth0",
			"01.2.3.4",
		]) {
			expect(resolve(policy, [["x-forwarded-for", bad]])).toBe(PEER);
		}
		expect(resolve(policy, [], "::ffff:127.0.0.1")).toBe("127.0.0.1");
	});

	// The same vectors are in crates/reloop-service/src/middleware/client_ip.rs.
	test("normalizes like the Rust side", () => {
		const vectors: [string, string][] = [
			[" 203.0.113.7 ", "203.0.113.7"],
			["203.0.113.7:8080", "203.0.113.7"],
			["::ffff:203.0.113.7", "203.0.113.7"],
			["[2001:DB8:0:0:0:0:0:1]:443", "2001:db8::1"],
			["[2001:db8::1]", "2001:db8::1"],
			["2001:0db8:0000:0000:0001:0000:0000:0001", "2001:db8::1:0:0:1"],
			["2001:db8:0:1:1:1:1:1", "2001:db8:0:1:1:1:1:1"],
			["::1", "::1"],
		];
		for (const [raw, expected] of vectors) {
			expect(parseIp(raw)).toBe(expected);
		}
	});

	test("reads the policy from the environment", () => {
		expect(clientIpPolicyFromEnv({})).toEqual(DEFAULT_CLIENT_IP_POLICY);
		expect(
			clientIpPolicyFromEnv({
				TRUSTED_PROXY_HOPS: "2",
				TRUST_CLOUDFLARE_HEADERS: "TRUE",
			}),
		).toEqual({ trustedProxyHops: 2, trustCloudflare: true });
		expect(
			clientIpPolicyFromEnv({
				TRUSTED_PROXY_HOPS: "nope",
				TRUST_CLOUDFLARE_HEADERS: "1",
			}),
		).toEqual(DEFAULT_CLIENT_IP_POLICY);
		expect(clientIpPolicyFromEnv({ TRUSTED_PROXY_HOPS: "0" })).toEqual({
			trustedProxyHops: 0,
			trustCloudflare: false,
		});
	});
});
