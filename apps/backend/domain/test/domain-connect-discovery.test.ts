import { describe, expect, it, mock } from "bun:test";
import {
	checkTemplateSupport,
	discoverDomainConnect,
	fetchDCSettings,
	parseDCHost,
	resolveDCHost,
	vetProviderUrl,
} from "@reloop/domain/utils/domain-connect-discovery";
import type {
	PinnedRequestInput,
	PinnedTransport,
	WebhookHttpResult,
} from "@reloop/webhook-delivery";

// Mock dns resolveTxt for testing resolveDCHost
const txt: Record<string, string> = {
	"_domainconnect.example.com": "api.domainconnect.godaddy.com",
	"_domainconnect.cf.example": "api.cloudflare.com/client/v4/dns/domainconnect",
	"_domainconnect.internal.example": "169.254.169.254",
	"_domainconnect.port.example": "metadata.example.org:8080",
	"_domainconnect.evil.example": "evil.example",
};
mock.module("@reloop/dns/resolver", () => ({
	resolver: {
		resolveTxt: async (hostname: string) => {
			const value = txt[hostname];
			if (value) return [[value]];
			throw new Error("DNS lookup failed");
		},
	},
}));

/** A pinned transport stub that records the URLs it was asked for. */
function transport(
	respond: (url: string) => { status: number; body?: string },
): { fn: PinnedTransport; calls: PinnedRequestInput[] } {
	const calls: PinnedRequestInput[] = [];
	const fn: PinnedTransport = async (input) => {
		calls.push(input);
		const { status, body = "" } = respond(input.url);
		return {
			status,
			headers: {},
			body,
			bodyBuffer: Buffer.from(body),
			durationMs: 1,
			resolved: { hostname: "x", addresses: [], pinnedIp: "1.1.1.1" },
		} as unknown as WebhookHttpResult;
	};
	return { fn, calls };
}

const godaddySettings = {
	providerId: "godaddy.com",
	providerName: "GoDaddy",
	urlSyncUX: "https://connect.godaddy.com",
	urlAPI: "https://api.domainconnect.godaddy.com",
};

describe("Domain Connect Discovery Utility", () => {
	it("resolveDCHost should query dns TXT and return the api host name", async () => {
		const host = await resolveDCHost("example.com");
		expect(host).toBe("api.domainconnect.godaddy.com");
	});

	it("resolveDCHost keeps a provider path (Cloudflare)", async () => {
		expect(await resolveDCHost("cf.example")).toBe(
			"api.cloudflare.com/client/v4/dns/domainconnect",
		);
	});

	it("resolveDCHost should return null if dns query fails", async () => {
		const host = await resolveDCHost("invalid-domain.com");
		expect(host).toBeNull();
	});

	it("resolveDCHost ignores IP literals and explicit ports", async () => {
		expect(await resolveDCHost("internal.example")).toBeNull();
		expect(await resolveDCHost("port.example")).toBeNull();
	});

	it("fetchDCSettings should fetch and parse setting json from provider endpoint", async () => {
		const t = transport(() => ({
			status: 200,
			body: JSON.stringify(godaddySettings),
		}));
		const settings = await fetchDCSettings(
			"api.domainconnect.godaddy.com",
			"example.com",
			t.fn,
		);
		expect(settings).not.toBeNull();
		expect(settings?.providerId).toBe("godaddy.com");
		expect(settings?.urlSyncUX).toBe("https://connect.godaddy.com");
		expect(t.calls[0]?.url).toBe(
			"https://api.domainconnect.godaddy.com/v2/example.com/settings",
		);
		// Only through the pinned client, on 443, never to private addresses.
		expect(t.calls[0]?.allowedPorts).toEqual([443]);
		expect(t.calls[0]?.allowPrivate).toBe(false);
	});

	it("checkTemplateSupport should verify if provider returns 200 for template path", async () => {
		const t = transport(() => ({ status: 200 }));
		const isSupported = await checkTemplateSupport(
			"https://api.domainconnect.godaddy.com",
			"reloop.sh",
			"email-setup",
			t.fn,
		);
		expect(isSupported).toBe(true);
	});
});

describe("Domain Connect SSRF guard", () => {
	const base = parseDCHost("api.domainconnect.godaddy.com");
	if (!base) throw new Error("fixture");

	it("rejects unsafe TXT values", () => {
		for (const bad of [
			"127.0.0.1",
			"[::1]",
			"localhost",
			"host.example:8443",
			"user@host.example",
			"http://host.example",
			"host.example/path?x=1",
		]) {
			expect(parseDCHost(bad)).toBeNull();
		}
	});

	it("rejects provider URLs off-site, off-port, non-https or with IPs", () => {
		for (const bad of [
			"http://api.godaddy.com",
			"https://api.godaddy.com:8443",
			"https://169.254.169.254/latest/meta-data",
			"https://internal.reloop.sh",
			"https://user:pw@api.godaddy.com",
			"https://api.godaddy.com/?next=https://evil.example",
			"file:///etc/passwd",
			42,
		]) {
			expect(vetProviderUrl(bad, base)).toBeNull();
		}
		expect(vetProviderUrl("https://dcc.godaddy.com/manage/", base)).toBe(
			"https://dcc.godaddy.com/manage",
		);
	});

	it("never fetches an off-site urlAPI from the settings JSON", async () => {
		const t = transport((url) =>
			url.endsWith("/settings")
				? {
						status: 200,
						body: JSON.stringify({
							...godaddySettings,
							urlAPI: "https://internal-admin.reloop.sh",
						}),
					}
				: { status: 200 },
		);
		const result = await discoverDomainConnect(
			"example.com",
			"reloop.sh",
			"email-setup",
			t.fn,
		);
		expect(result.supported).toBe(false);
		expect(t.calls.map((c) => c.url)).toEqual([
			"https://api.domainconnect.godaddy.com/v2/example.com/settings",
		]);
	});

	it("drops an off-site urlSyncUX (open redirect)", async () => {
		const t = transport(() => ({
			status: 200,
			body: JSON.stringify({
				...godaddySettings,
				urlSyncUX: "https://evil.example/phish",
			}),
		}));
		const result = await discoverDomainConnect(
			"example.com",
			"reloop.sh",
			"email-setup",
			t.fn,
		);
		expect(result.supported).toBe(false);
		expect(result.urlSyncUX).toBeNull();
	});
});
