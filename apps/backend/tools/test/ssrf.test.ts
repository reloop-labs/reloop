import { describe, expect, test } from "bun:test";
import {
	hostnameResolvesPublic,
	isBlockedHostname,
	isPrivateOrBlockedIP,
} from "../src/lib/ssrf";

describe("isPrivateOrBlockedIP", () => {
	test.each([
		"64:ff9b::a00:5", // NAT64 -> 10.0.0.5
		"64:ff9b:1::1", // local-use NAT64
		"2002:7f00:1::1", // 6to4 -> 127.0.0.1
		"2001:0:4136:e378::1", // Teredo
		"::7f00:1", // IPv4-compatible ::127.0.0.1
		"::127.0.0.1",
		"::ffff:7f00:1", // IPv4-mapped in hex form
		"::ffff:10.0.0.5",
		"ff02::1", // multicast
		"fec0::1", // site-local
		"fe80::1",
		"fd00::1",
		"100::1", // discard-only
		"::",
		"::1",
		"192.0.0.8", // IETF protocol assignments
		"192.88.99.1", // 6to4 relay anycast
		"127.0.0.1",
		"169.254.169.254",
		"10.1.2.3",
		"172.20.0.4",
		"192.168.1.1",
		"100.64.0.1",
		"0.0.0.0",
		"240.0.0.1",
		"not-an-ip",
	])("blocks %s", (ip) => {
		expect(isPrivateOrBlockedIP(ip)).toBe(true);
	});

	test.each(["1.1.1.1", "93.184.216.34", "2606:4700:4700::1111"])(
		"allows public %s",
		(ip) => {
			expect(isPrivateOrBlockedIP(ip)).toBe(false);
		},
	);
});

describe("isBlockedHostname", () => {
	test.each([
		"localhost",
		"redis", // single-label container name
		"postgres.",
		"kubernetes.default.svc.cluster.local",
		"metadata.google.internal",
		"printer.home.arpa",
		"[::1]",
		"127.0.0.1",
	])("blocks %s", (host) => {
		expect(isBlockedHostname(host)).toBe(true);
	});

	test("allows a public name", () => {
		expect(isBlockedHostname("reloop.sh")).toBe(false);
	});
});

describe("hostnameResolvesPublic", () => {
	test("rejects a name with any private answer", async () => {
		expect(
			await hostnameResolvesPublic("mixed.example", async () => [
				{ address: "93.184.216.34" },
				{ address: "64:ff9b::a00:5" },
			]),
		).toBe(false);
	});

	test("rejects internal names without resolving them", async () => {
		let looked = false;
		expect(
			await hostnameResolvesPublic("redis", async () => {
				looked = true;
				return [{ address: "93.184.216.34" }];
			}),
		).toBe(false);
		expect(looked).toBe(false);
	});
});
