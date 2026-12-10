import { describe, expect, test } from "bun:test";
import { createRateLimitKey, getIP } from "@better-auth/core/utils/ip";
import {
	type ClientIpPolicy,
	clientIp,
	DEFAULT_CLIENT_IP_POLICY,
} from "@reloop/auth/middleware/client-ip";
import { authIpAddressOptions } from "@reloop/auth/server/ip-address";
import type { BetterAuthOptions } from "better-auth";

// better-auth's rate limiter keys on `getIP(request, options)`; with no
// trustworthy IP it falls back to 127.0.0.1 under NODE_ENV=test (in
// production, one shared bucket per path).
const NO_IP = "127.0.0.1";
const SIGN_IN = "/sign-in/email";

function options(policy: ClientIpPolicy): BetterAuthOptions {
	return { advanced: { ipAddress: authIpAddressOptions(policy) } };
}

function identity(
	headers: Record<string, string>,
	policy: ClientIpPolicy = DEFAULT_CLIENT_IP_POLICY,
): string {
	const request = new Request(`http://localhost/api/auth/v1${SIGN_IN}`, {
		method: "POST",
		headers,
	});
	return createRateLimitKey(getIP(request, options(policy)) ?? NO_IP, SIGN_IN);
}

describe("better-auth client IP (login and sign-up rate limits)", () => {
	test("a forged x-client-ip does not change the rate-limit identity", () => {
		const real = { "x-forwarded-for": "203.0.113.7" };
		const expected = createRateLimitKey("203.0.113.7", SIGN_IN);
		expect(identity(real)).toBe(expected);
		for (const forged of ["1.1.1.1", "2.2.2.2", "9.9.9.9"]) {
			expect(identity({ ...real, "x-client-ip": forged })).toBe(expected);
		}
	});

	test("x-client-ip alone is not an identity either", () => {
		expect(identity({ "x-client-ip": "1.1.1.1" })).toBe(
			createRateLimitKey(NO_IP, SIGN_IN),
		);
	});

	test("the previous header list let x-client-ip pick the bucket", () => {
		const old: BetterAuthOptions = {
			advanced: {
				ipAddress: { ipAddressHeaders: ["x-client-ip", "x-forwarded-for"] },
			},
		};
		const request = new Request("http://localhost/", {
			headers: { "x-client-ip": "1.1.1.1", "x-forwarded-for": "203.0.113.7" },
		});
		expect(getIP(request, old)).toBe("1.1.1.1");
	});

	test("ignores x-real-ip and cf-connecting-ip by default", () => {
		expect(
			identity({
				"x-real-ip": "1.1.1.1",
				"cf-connecting-ip": "2.2.2.2",
				"x-forwarded-for": "203.0.113.7",
			}),
		).toBe(createRateLimitKey("203.0.113.7", SIGN_IN));
	});

	test("a client-written X-Forwarded-For prefix never becomes the identity", () => {
		expect(identity({ "x-forwarded-for": "1.1.1.1, 203.0.113.7" })).toBe(
			createRateLimitKey(NO_IP, SIGN_IN),
		);
	});

	test("agrees with the shared policy behind one proxy", () => {
		for (const ip of ["203.0.113.7", "::ffff:203.0.113.7"]) {
			const headers = new Headers({ "x-forwarded-for": ip });
			expect(getIP(headers, options(DEFAULT_CLIENT_IP_POLICY))).toBe(
				clientIp(headers, undefined, DEFAULT_CLIENT_IP_POLICY) ?? null,
			);
		}
	});

	test("honours cf-connecting-ip only when Cloudflare is trusted", () => {
		const sent = {
			"cf-connecting-ip": "198.51.100.4",
			"x-forwarded-for": "203.0.113.7",
		};
		const cloudflare = { ...DEFAULT_CLIENT_IP_POLICY, trustCloudflare: true };
		expect(identity(sent, cloudflare)).toBe(
			createRateLimitKey("198.51.100.4", SIGN_IN),
		);
		expect(authIpAddressOptions(DEFAULT_CLIENT_IP_POLICY)).toEqual({
			ipAddressHeaders: ["x-forwarded-for"],
		});
	});

	test("reads no header when no proxy is trusted", () => {
		const none = { ...DEFAULT_CLIENT_IP_POLICY, trustedProxyHops: 0 };
		expect(identity({ "x-forwarded-for": "203.0.113.7" }, none)).toBe(
			createRateLimitKey(NO_IP, SIGN_IN),
		);
	});
});
