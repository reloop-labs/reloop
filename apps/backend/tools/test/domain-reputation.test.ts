import { describe, expect, it, spyOn } from "bun:test";
import dns from "node:dns/promises";
import type tls from "node:tls";
import { checkDomainReputationController } from "@be/tools/routes/tools/domain-reputation/domain-reputation.controllers";
import {
	checkDomainReputation,
	checkSsl,
	inspectDnsHealth,
	isValidDomain,
	normalizeDomain,
	type TlsConnect,
} from "@be/tools/routes/tools/domain-reputation/domain-reputation.service";

describe("Domain Reputation Service", () => {
	describe("normalizeDomain", () => {
		it("normalizes domains and strips protocols, paths, www, ports, and trailing slashes", () => {
			expect(normalizeDomain("https://reloop.sh/tools")).toBe("reloop.sh");
			expect(normalizeDomain("HTTP://WWW.STRIPE.COM/")).toBe("stripe.com");
			expect(normalizeDomain("  github.com:443  ")).toBe("github.com");
			expect(normalizeDomain("example.com?query=1")).toBe("example.com");
			expect(normalizeDomain("domain.com.")).toBe("domain.com");
		});
	});

	describe("isValidDomain", () => {
		it("identifies valid and invalid domain formats", () => {
			expect(isValidDomain("reloop.sh")).toBe(true);
			expect(isValidDomain("sub.domain.co.uk")).toBe(true);
			expect(isValidDomain("google.com")).toBe(true);

			expect(isValidDomain("")).toBe(false);
			expect(isValidDomain("nodot")).toBe(false);
			expect(isValidDomain("invalid_domain.com")).toBe(false);
			expect(isValidDomain("-invalid.com")).toBe(false);
		});
	});

	describe("checkDomainReputation Integration", () => {
		it("evaluates a live production domain with score, grade, and breakdown", async () => {
			const report = await checkDomainReputation("reloop.sh");

			expect(report.domain).toBe("reloop.sh");
			expect(report.score).toBeGreaterThanOrEqual(0);
			expect(report.score).toBeLessThanOrEqual(100);
			expect(["A+", "A", "B", "C", "D", "F"]).toContain(report.grade);
			expect(["excellent", "good", "fair", "poor", "critical"]).toContain(
				report.verdict,
			);

			// Breakdowns exist
			expect(report.breakdown.authentication).toBeDefined();
			expect(report.breakdown.blocklist).toBeDefined();
			expect(report.breakdown.domainAge).toBeDefined();
			expect(report.breakdown.dnsHealth).toBeDefined();

			// Checks list
			expect(report.checks.length).toBeGreaterThanOrEqual(5);

			// Recommendations
			expect(Array.isArray(report.recommendations)).toBe(true);
		}, 15000);

		it("throws an error for invalid domains", async () => {
			expect(checkDomainReputation("not-a-domain")).rejects.toThrow();
		});

		it("grades a Spamhaus DBL listing as F regardless of DNS hygiene", async () => {
			// Spamhaus blocks queries from public resolvers and cloud data centers (e.g. GitHub Actions/Azure)
			// with 127.255.255.254, which evaluates to a query error instead of a listing.
			// Mock the Resolver for dbltest.com to make the test deterministic across CI and local environments.
			const originalResolve4 = dns.Resolver.prototype.resolve4;
			const resolve4Spy = spyOn(
				dns.Resolver.prototype,
				"resolve4",
			).mockImplementation(async function (
				this: dns.Resolver,
				hostname: string,
				...args: unknown[]
			) {
				if (hostname === "dbltest.com.dbl.spamhaus.org") {
					return ["127.0.1.2"];
				}
				return (
					originalResolve4 as (...a: unknown[]) => Promise<string[]>
				).apply(this, [hostname, ...args]);
			} as unknown as typeof dns.Resolver.prototype.resolve4);

			try {
				// dbltest.com is Spamhaus' permanent DBL test point
				const report = await checkDomainReputation("dbltest.com");
				expect(report.details.blocklist.listedCount).toBeGreaterThanOrEqual(1);
				expect(report.breakdown.blocklist.status).toBe("fail");
				expect(report.grade).toBe("F");
				expect(report.verdictLabel).toContain("Spamhaus DBL");
			} finally {
				resolve4Spy.mockRestore();
			}
		}, 15000);

		it("does not count a null MX (RFC 7505) as a mail server", async () => {
			// example.com publishes "MX 0 ." and accepts no email
			const report = await checkDomainReputation("example.com");
			const mx = report.checks.find((c) => c.id === "dns_mx");
			expect(report.details.dnsHealth.mxRecords).toEqual([]);
			expect(mx?.status).toBe("info");
			expect(report.verdictLabel).toContain("null MX");
		}, 15000);
	});

	describe("checkDomainReputationController", () => {
		it("processes valid domain through controller", async () => {
			const result = await checkDomainReputationController("reloop.sh");
			expect(result.domain).toBe("reloop.sh");
			expect(result.score).toBeGreaterThanOrEqual(0);
		}, 15000);

		it("throws ToolsErrors on empty or invalid input", async () => {
			expect(checkDomainReputationController("")).rejects.toThrow();
			expect(checkDomainReputationController("not_valid")).rejects.toThrow();
		});
	});
});

describe("domain-reputation never touches or reveals internal addresses", () => {
	const recordingConnect = (hosts: string[]): TlsConnect =>
		((options: tls.ConnectionOptions) => {
			hosts.push(String(options.host));
			// No handshake: the fake socket times out straight away.
			const socket = {
				on: (event: string, handler: () => void) => {
					if (event === "timeout") queueMicrotask(handler);
					return socket;
				},
				destroy: () => {},
			};
			return socket as unknown as tls.TLSSocket;
		}) as TlsConnect;

	const resolverWith = (a: string[]) => ({
		resolve4: async () => a,
		resolveNs: async () => ["ns1.example.net", "ns2.example.net"],
		reverse: async () => ["ptr.example.net"],
	});

	it("drops private, loopback and metadata A records and skips TLS", async () => {
		const hosts: string[] = [];
		const result = await inspectDnsHealth("corp.example", {
			resolver: resolverWith(["10.0.0.5", "127.0.0.1", "169.254.169.254"]),
			connect: recordingConnect(hosts),
		});
		expect(result.aRecords).toEqual([]);
		expect(result.sslInfo.valid).toBe(false);
		expect(result.hasPtr).toBe(false);
		expect(hosts).toEqual([]);
	});

	it("keeps public A records and connects to the checked IP, not the name", async () => {
		const hosts: string[] = [];
		const result = await inspectDnsHealth("public.example", {
			resolver: resolverWith(["10.0.0.5", "93.184.216.34"]),
			connect: recordingConnect(hosts),
		});
		expect(hosts).toEqual(["93.184.216.34"]);
		expect(result.aRecords).toEqual(["93.184.216.34"]);
		expect(result.hasPtr).toBe(true);
	});

	it("refuses a TLS connection to a private address even if asked directly", async () => {
		const hosts: string[] = [];
		expect(
			await checkSsl("x.example", "172.17.0.2", recordingConnect(hosts)),
		).toEqual({
			valid: false,
		});
		expect(
			await checkSsl("x.example", "64:ff9b::a00:5", recordingConnect(hosts)),
		).toEqual({
			valid: false,
		});
		expect(hosts).toEqual([]);
	});

	it("rejects internal-only and numeric names before any lookup", () => {
		expect(isValidDomain("redis.svc.cluster.local")).toBe(false);
		expect(isValidDomain("metadata.google.internal")).toBe(false);
		expect(isValidDomain("0x7f.1")).toBe(false);
		expect(isValidDomain("127.1")).toBe(false);
	});
});
