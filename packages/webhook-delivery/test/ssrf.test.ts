import { describe, expect, spyOn, test } from "bun:test";
import dns from "node:dns";
import {
	classifyIP,
	isAlwaysBlockedIP,
	isPrivateNetworkIP,
	isPrivateOrBlockedIP,
	isSsrfPrivateAllowedByEnv,
	parseIPv4Literal,
	resolvePublicTarget,
	SsrfBlockedError,
} from "../src/index";

describe("isPrivateOrBlockedIP", () => {
	test("blocks loopback and private v4", () => {
		expect(isPrivateOrBlockedIP("127.0.0.1")).toBe(true);
		expect(isPrivateOrBlockedIP("10.0.0.5")).toBe(true);
		expect(isPrivateOrBlockedIP("192.168.1.1")).toBe(true);
		expect(isPrivateOrBlockedIP("172.16.0.1")).toBe(true);
		expect(isPrivateOrBlockedIP("172.31.255.255")).toBe(true);
		expect(isPrivateOrBlockedIP("169.254.169.254")).toBe(true);
		expect(isPrivateOrBlockedIP("100.64.0.1")).toBe(true);
		expect(isPrivateOrBlockedIP("0.0.0.0")).toBe(true);
	});

	test("allows public v4", () => {
		expect(isPrivateOrBlockedIP("8.8.8.8")).toBe(false);
		expect(isPrivateOrBlockedIP("1.1.1.1")).toBe(false);
		expect(isPrivateOrBlockedIP("172.32.0.1")).toBe(false);
		expect(isPrivateOrBlockedIP("172.15.0.1")).toBe(false);
	});

	test("blocks private v6", () => {
		expect(isPrivateOrBlockedIP("::1")).toBe(true);
		expect(isPrivateOrBlockedIP("fe80::1")).toBe(true);
		expect(isPrivateOrBlockedIP("fd00::1")).toBe(true);
		expect(isPrivateOrBlockedIP("::ffff:127.0.0.1")).toBe(true);
	});
});

describe("private vs always-blocked ranges", () => {
	test("classifies RFC1918 and loopback as private-network only", () => {
		for (const ip of [
			"127.0.0.1",
			"10.0.0.5",
			"192.168.1.1",
			"172.16.0.1",
			"::1",
			"fd00::1",
			"::ffff:10.0.0.1",
		]) {
			expect(isPrivateNetworkIP(ip)).toBe(true);
			expect(isAlwaysBlockedIP(ip)).toBe(false);
		}
	});

	test("keeps link-local, multicast, unspecified, and reserved always blocked", () => {
		for (const ip of [
			"169.254.169.254",
			"169.254.0.1",
			"0.0.0.0",
			"100.64.0.1",
			"198.18.0.1",
			"224.0.0.1",
			"255.255.255.255",
			"::",
			"fe80::1",
			"::ffff:169.254.169.254",
		]) {
			expect(isAlwaysBlockedIP(ip)).toBe(true);
			expect(isPrivateOrBlockedIP(ip)).toBe(true);
		}
	});
});

describe("resolvePublicTarget", () => {
	test("blocks a private address unless allowPrivate is set", async () => {
		await expect(resolvePublicTarget("127.0.0.1")).rejects.toBeInstanceOf(
			SsrfBlockedError,
		);
		await expect(
			resolvePublicTarget("127.0.0.1", { allowPrivate: false }),
		).rejects.toBeInstanceOf(SsrfBlockedError);
		const target = await resolvePublicTarget("127.0.0.1", {
			allowPrivate: true,
		});
		expect(target.pinnedIp).toBe("127.0.0.1");
	});

	test("allowPrivate still blocks metadata and other non-private ranges", async () => {
		for (const ip of [
			"169.254.169.254",
			"0.0.0.0",
			"100.64.1.1",
			"198.19.0.1",
			"224.0.0.1",
			"::",
			"fe80::1",
		]) {
			await expect(
				resolvePublicTarget(ip, { allowPrivate: true }),
			).rejects.toBeInstanceOf(SsrfBlockedError);
		}
	});

	test("allowPrivate permits RFC1918 and unique-local targets", async () => {
		expect(
			(await resolvePublicTarget("10.0.0.8", { allowPrivate: true })).pinnedIp,
		).toBe("10.0.0.8");
		expect(
			(await resolvePublicTarget("192.168.0.2", { allowPrivate: true }))
				.pinnedIp,
		).toBe("192.168.0.2");
		expect(
			(await resolvePublicTarget("::1", { allowPrivate: true })).pinnedIp,
		).toBe("::1");
	});

	test("strips brackets from literal IPv6 hostnames", async () => {
		const target = await resolvePublicTarget("[::1]", { allowPrivate: true });
		expect(target.pinnedIp).toBe("::1");
		expect(target.family).toBe(6);
	});

	test("prefer IPv4 when allowPrivate resolves dual-stack localhost", async () => {
		const target = await resolvePublicTarget("localhost", {
			allowPrivate: true,
		});
		expect(["127.0.0.1", "::1"]).toContain(target.pinnedIp);
		if (target.allIps.includes("127.0.0.1") && target.allIps.includes("::1")) {
			expect(target.pinnedIp).toBe("127.0.0.1");
			expect(target.family).toBe(4);
		}
	});

	test("public addresses resolve either way", async () => {
		expect((await resolvePublicTarget("1.1.1.1")).pinnedIp).toBe("1.1.1.1");
		expect(
			(await resolvePublicTarget("1.1.1.1", { allowPrivate: true })).pinnedIp,
		).toBe("1.1.1.1");
	});
});

describe("embedded IPv4 in IPv6 (all spellings)", () => {
	test("IPv4-mapped hex form is judged by the IPv4 it reaches", () => {
		// WHATWG URL rewrites [::ffff:169.254.169.254] to this hex form.
		expect(classifyIP("::ffff:a9fe:a9fe")).toBe("blocked");
		expect(classifyIP("::ffff:7f00:1")).toBe("private");
		expect(classifyIP("::ffff:a00:1")).toBe("private");
		expect(classifyIP("0:0:0:0:0:ffff:7f00:0001")).toBe("private");
		expect(classifyIP("[::ffff:7f00:1]")).toBe("private");
		expect(classifyIP("::ffff:808:808")).toBe("public");
		expect(isPrivateOrBlockedIP("::ffff:a9fe:a9fe")).toBe(true);
		expect(isPrivateOrBlockedIP("::FFFF:7F00:1")).toBe(true);
	});

	test("NAT64 64:ff9b::/96 uses the embedded IPv4", () => {
		expect(classifyIP("64:ff9b::a9fe:a9fe")).toBe("blocked");
		expect(classifyIP("64:ff9b::169.254.169.254")).toBe("blocked");
		expect(classifyIP("64:ff9b::7f00:1")).toBe("private");
		expect(classifyIP("64:ff9b::808:808")).toBe("public");
		// Local-use NAT64 prefix has an operator-defined embedding.
		expect(classifyIP("64:ff9b:1::a9fe:a9fe")).toBe("blocked");
	});

	test("6to4 2002::/16 is only public when the tunnel endpoint is", () => {
		expect(classifyIP("2002:7f00:1::1")).toBe("blocked");
		expect(classifyIP("2002:a9fe:a9fe::")).toBe("blocked");
		expect(classifyIP("2002:a00:1::1")).toBe("blocked");
		expect(classifyIP("2002:808:808::1")).toBe("public");
	});

	test("Teredo, IPv4-compatible and SIIT forms are blocked", () => {
		expect(classifyIP("2001:0:4136:e378:8000:63bf:3fff:fdd2")).toBe("blocked");
		expect(classifyIP("2001::1")).toBe("blocked");
		expect(classifyIP("::7f00:1")).toBe("blocked");
		expect(classifyIP("::127.0.0.1")).toBe("blocked");
		expect(classifyIP("::8.8.8.8")).toBe("blocked");
		expect(classifyIP("::ffff:0:7f00:1")).toBe("blocked");
	});
});

describe("IPv6 special-purpose ranges", () => {
	test.each([
		["::", "blocked"],
		["::1", "private"],
		["fc00::1", "private"],
		["fdff:ffff::1", "private"],
		["fe80::1", "blocked"],
		["febf::1", "blocked"],
		["fec0::1", "blocked"],
		["ff02::1", "blocked"],
		["ff0e::1", "blocked"],
		["100::1", "blocked"],
		["2001:db8::1", "blocked"],
		["3fff::1", "blocked"],
		["5f00::1", "blocked"],
		["4000::1", "blocked"],
		["fe80::1%eth0", "invalid"],
		["2606:4700:4700::1111", "public"],
		["2a00:1450:4001:80b::200e", "public"],
	] as const)("%s is %s", (ip, expected) => {
		expect(classifyIP(ip)).toBe(expected);
	});
});

describe("IPv4 special-purpose ranges", () => {
	test.each([
		["0.0.0.0", "blocked"],
		["0.1.2.3", "blocked"],
		["100.64.0.1", "blocked"],
		["100.127.255.255", "blocked"],
		["100.128.0.1", "public"],
		["169.254.169.254", "blocked"],
		["192.0.0.170", "blocked"],
		["192.0.2.1", "blocked"],
		["198.18.0.1", "blocked"],
		["198.19.255.255", "blocked"],
		["198.20.0.1", "public"],
		["198.51.100.7", "blocked"],
		["203.0.113.9", "blocked"],
		["224.0.0.1", "blocked"],
		["239.255.255.250", "blocked"],
		["240.0.0.1", "blocked"],
		["255.255.255.255", "blocked"],
		["127.255.0.1", "private"],
		["10.1.2.3", "private"],
		["172.16.0.1", "private"],
		["192.168.0.1", "private"],
		["8.8.8.8", "public"],
		["not-an-ip", "invalid"],
		["1.2.3", "invalid"],
	] as const)("%s is %s", (ip, expected) => {
		expect(classifyIP(ip)).toBe(expected);
	});
});

describe("parseIPv4Literal (inet_aton forms)", () => {
	test.each([
		["2130706433", "127.0.0.1"],
		["0x7f.1", "127.0.0.1"],
		["0x7f000001", "127.0.0.1"],
		["0177.0.0.1", "127.0.0.1"],
		["127.1", "127.0.0.1"],
		["0", "0.0.0.0"],
		["0xa9fea9fe", "169.254.169.254"],
		["169.254.43518", "169.254.169.254"],
		["127.0.0.1.", "127.0.0.1"],
	] as const)("%s -> %s", (input, expected) => {
		expect(parseIPv4Literal(input)).toBe(expected);
	});

	test.each([
		"example.com",
		"1.2.3.4.5",
		"256.1.1.1",
		"08.1.1.1",
		"4294967296",
		"",
		"1..2",
	])("%s is not an IPv4 literal", (input) => {
		expect(parseIPv4Literal(input)).toBeNull();
	});
});

describe("resolvePublicTarget bypasses", () => {
	test.each([
		"2130706433",
		"0x7f.1",
		"0177.0.0.1",
		"127.1",
		"0",
		"0xa9fea9fe",
		"::ffff:a9fe:a9fe",
		"[::ffff:7f00:1]",
		"64:ff9b::a9fe:a9fe",
		"2002:a9fe:a9fe::1",
		"::7f00:1",
		"fe80::1%25eth0",
	])("rejects %s without touching DNS", async (host) => {
		const lookup = spyOn(dns.promises, "lookup");
		try {
			await expect(resolvePublicTarget(host)).rejects.toBeInstanceOf(
				SsrfBlockedError,
			);
			expect(lookup).not.toHaveBeenCalled();
		} finally {
			lookup.mockRestore();
		}
	});

	test("numeric shorthand pins the normalized address", async () => {
		const target = await resolvePublicTarget("134744072");
		expect(target.pinnedIp).toBe("8.8.8.8");
		expect(target.family).toBe(4);
	});

	test("rejects when any DNS answer is private (mixed rebinding answer)", async () => {
		const lookup = spyOn(dns.promises, "lookup").mockResolvedValue([
			{ address: "93.184.216.34", family: 4 },
			{ address: "169.254.169.254", family: 4 },
		] as never);
		try {
			await expect(
				resolvePublicTarget("rebind.example"),
			).rejects.toBeInstanceOf(SsrfBlockedError);
		} finally {
			lookup.mockRestore();
		}
	});

	test("rejects DNS answers that are IPv4-mapped/NAT64 private addresses", async () => {
		for (const address of ["::ffff:7f00:1", "64:ff9b::a9fe:a9fe"]) {
			const lookup = spyOn(dns.promises, "lookup").mockResolvedValue([
				{ address, family: 6 },
			] as never);
			try {
				await expect(
					resolvePublicTarget("rebind.example"),
				).rejects.toBeInstanceOf(SsrfBlockedError);
			} finally {
				lookup.mockRestore();
			}
		}
	});

	test("empty host is rejected", async () => {
		await expect(resolvePublicTarget("")).rejects.toBeInstanceOf(
			SsrfBlockedError,
		);
	});
});

describe("SSRF_ALLOW_PRIVATE opt-out", () => {
	test("is off unless explicitly enabled outside production", () => {
		expect(isSsrfPrivateAllowedByEnv({})).toBe(false);
		// The old behaviour: anything other than NODE_ENV=production disabled
		// the guard. An unset NODE_ENV must not.
		expect(isSsrfPrivateAllowedByEnv({ NODE_ENV: "development" })).toBe(false);
		expect(isSsrfPrivateAllowedByEnv({ SSRF_ALLOW_PRIVATE: "1" })).toBe(false);
		expect(isSsrfPrivateAllowedByEnv({ SSRF_ALLOW_PRIVATE: "true" })).toBe(
			true,
		);
		expect(
			isSsrfPrivateAllowedByEnv({
				SSRF_ALLOW_PRIVATE: "true",
				NODE_ENV: "production",
			}),
		).toBe(false);
	});

	test("resolvePublicTarget defaults allowPrivate from the env", async () => {
		const prev = process.env.SSRF_ALLOW_PRIVATE;
		try {
			delete process.env.SSRF_ALLOW_PRIVATE;
			await expect(resolvePublicTarget("127.0.0.1")).rejects.toBeInstanceOf(
				SsrfBlockedError,
			);
			process.env.SSRF_ALLOW_PRIVATE = "true";
			expect((await resolvePublicTarget("127.0.0.1")).pinnedIp).toBe(
				"127.0.0.1",
			);
			// Metadata stays blocked even with the opt-out.
			await expect(
				resolvePublicTarget("169.254.169.254"),
			).rejects.toBeInstanceOf(SsrfBlockedError);
		} finally {
			if (prev === undefined) delete process.env.SSRF_ALLOW_PRIVATE;
			else process.env.SSRF_ALLOW_PRIVATE = prev;
		}
	});
});
