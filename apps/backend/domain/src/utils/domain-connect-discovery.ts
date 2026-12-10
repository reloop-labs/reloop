import { isIP } from "node:net";
import { resolver } from "@reloop/dns/resolver";
import { type PinnedTransport, requestPinned } from "@reloop/webhook-delivery";
import { log as evlog } from "evlog";
import { useLogger } from "evlog/elysia";

export interface DCSettings {
	providerId: string;
	providerName: string;
	providerDisplayName?: string;
	urlSyncUX?: string; // URL for sync flow consent page
	urlAsyncUX?: string; // URL for async flow (not used)
	urlAPI: string; // REST API base URL
	width?: number;
	height?: number;
}

export interface DCDiscoveryResult {
	supported: boolean;
	templateSupported: boolean;
	provider: { id: string; name: string; displayName: string } | null;
	urlSyncUX: string | null;
	urlAPI: string | null;
	error?: string;
}

/*
 * SSRF: everything here is chosen by whoever controls the customer's DNS.
 * The `_domainconnect` TXT picks the settings host, and the settings JSON
 * picks `urlAPI` (fetched by us) and `urlSyncUX` (where we send the user).
 * So:
 * - the TXT must be a public DNS name (no IP literal, port or credentials);
 * - `urlAPI` / `urlSyncUX` must be https on the default port, a DNS name,
 *   and on the same site as the TXT host (Cloudflare: api.cloudflare.com →
 *   dash.cloudflare.com), so provider JSON cannot aim us or the user at a
 *   third party;
 * - every fetch goes through the shared pinned client: https:443 only, every
 *   resolved address must be public, the socket connects to the vetted IP
 *   (no DNS rebinding), redirects are not followed, and the body is capped.
 */

/** Wall-clock budget per provider call. */
const DC_TIMEOUT_MS = 10_000;
/** Settings JSON is a few hundred bytes; never buffer more than this. */
const DC_MAX_BYTES = 64 * 1024;

const LABEL = /^(?!-)[a-z0-9-]{1,63}(?<!-)$/;

function getLogger() {
	try {
		return useLogger();
	} catch {
		// Outside a request (tests, scripts): log without request context.
		return {
			info: (msg: string) => evlog.info("domain", msg),
			warn: (msg: string) => evlog.warn("domain", msg),
			error: (msg: string) => evlog.error("domain", msg),
		};
	}
}

/** A public DNS name: 2+ labels, alphabetic TLD, not an IP literal. */
export function isPublicHostname(hostname: string): boolean {
	const host = hostname.toLowerCase();
	if (host.length > 253 || isIP(host) !== 0 || host.startsWith("[")) {
		return false;
	}
	const labels = host.split(".");
	if (labels.length < 2 || !labels.every((label) => LABEL.test(label))) {
		return false;
	}
	return /^[a-z]{2,63}$/.test(labels[labels.length - 1] ?? "");
}

/**
 * The site a hostname belongs to: its last two labels, or three under a
 * two-letter ccTLD with a short second level (`example.co.uk`). An
 * approximation of the public suffix list that is good enough to keep
 * provider URLs on the provider's own domain.
 */
export function siteOf(hostname: string): string {
	const labels = hostname.toLowerCase().split(".");
	const tld = labels[labels.length - 1] ?? "";
	const sld = labels[labels.length - 2] ?? "";
	const take =
		labels.length >= 3 &&
		tld.length === 2 &&
		/^(co|com|net|org|gov|edu|ac|or|ne|go)$/.test(sld)
			? 3
			: 2;
	return labels.slice(-take).join(".");
}

/**
 * Parse a `_domainconnect` TXT value (`host[/path]`, e.g.
 * `api.cloudflare.com/client/v4/dns/domainconnect`) into a vetted https
 * base URL, or null when it is not a plain public host and path.
 */
export function parseDCHost(txt: string): URL | null {
	const value = txt.trim().replace(/\/+$/, "");
	if (!value || /[\s?#@\\]/.test(value) || value.includes("://")) return null;
	let url: URL;
	try {
		url = new URL(`https://${value}`);
	} catch {
		return null;
	}
	if (url.port !== "" || !isPublicHostname(url.hostname)) return null;
	return url;
}

/**
 * Vet a URL from the provider's settings JSON: https, default port, no
 * credentials, query or fragment, and on the same site as the TXT host.
 * Returns it without a trailing slash (callers append paths), or null.
 */
export function vetProviderUrl(raw: unknown, dcHost: URL): string | null {
	if (typeof raw !== "string" || raw.length > 2048) return null;
	let url: URL;
	try {
		url = new URL(raw);
	} catch {
		return null;
	}
	if (
		url.protocol !== "https:" ||
		url.port !== "" ||
		url.username !== "" ||
		url.password !== "" ||
		url.search !== "" ||
		url.hash !== "" ||
		!isPublicHostname(url.hostname) ||
		siteOf(url.hostname) !== siteOf(dcHost.hostname)
	) {
		return null;
	}
	return `${url.origin}${url.pathname.replace(/\/+$/, "")}`;
}

/** One pinned GET to a provider. */
function providerGet(transport: PinnedTransport, url: string) {
	return transport({
		url,
		method: "GET",
		headers: { accept: "application/json" },
		timeoutMs: DC_TIMEOUT_MS,
		maxBytes: DC_MAX_BYTES,
		allowedPorts: [443],
		// Never let the env's local-dev opt-out reach a customer-chosen host.
		allowPrivate: false,
	});
}

/**
 * Full discovery: DNS TXT → settings API → template check.
 */
export async function discoverDomainConnect(
	rootDomain: string,
	providerId: string,
	serviceId: string,
	transport: PinnedTransport = requestPinned,
): Promise<DCDiscoveryResult> {
	const log = getLogger();
	const notSupported: DCDiscoveryResult = {
		supported: false,
		templateSupported: false,
		provider: null,
		urlSyncUX: null,
		urlAPI: null,
	};

	const t0 = Date.now();
	try {
		// Step 1: DNS TXT lookup for _domainconnect
		const dcHost = await resolveDCHost(rootDomain);
		if (!dcHost) {
			log.info(`No Domain Connect TXT record found for ${rootDomain}`);
			return {
				...notSupported,
				error: "DNS provider does not support Domain Connect",
			};
		}

		// Step 2: Fetch provider settings
		const settings = await fetchDCSettings(dcHost, rootDomain, transport);
		if (!settings || !settings.urlSyncUX) {
			log.info(`Domain Connect settings missing urlSyncUX for ${rootDomain}`);
			return {
				...notSupported,
				error: "DNS provider does not support synchronous flow",
			};
		}

		// Step 3: Check if our template is onboarded
		const templateOk = await checkTemplateSupport(
			settings.urlAPI,
			providerId,
			serviceId,
			transport,
		);

		log.info(
			`DC discovery for ${rootDomain}: supported=${true} templateSupported=${templateOk} provider=${settings.providerDisplayName || settings.providerName} (${Date.now() - t0}ms)`,
		);

		return {
			supported: true,
			templateSupported: templateOk,
			provider: {
				id: settings.providerId,
				name: settings.providerName,
				displayName: settings.providerDisplayName || settings.providerName,
			},
			urlSyncUX: settings.urlSyncUX,
			urlAPI: settings.urlAPI,
			error: templateOk
				? undefined
				: "DNS provider supports Domain Connect but has not onboarded the Reloop template yet",
		};
	} catch (error) {
		log.error(
			`Domain Connect discovery failed for ${rootDomain} (${Date.now() - t0}ms): ${error}`,
		);
		return { ...notSupported, error: "Discovery failed" };
	}
}

/**
 * Resolve the _domainconnect TXT record → the provider's DC API base
 * (`host[/path]`), or null when missing or not a plain public host.
 */
export async function resolveDCHost(
	rootDomain: string,
): Promise<string | null> {
	const log = getLogger();
	const t0 = Date.now();
	try {
		const records = await resolver.resolveTxt(`_domainconnect.${rootDomain}`);
		const flat = records.flat();
		const raw = flat[0] || null;
		const parsed = raw ? parseDCHost(raw) : null;
		if (raw && !parsed) {
			log.warn(
				`DC DNS lookup _domainconnect.${rootDomain}: ignoring unsafe value (${Date.now() - t0}ms)`,
			);
			return null;
		}
		log.info(
			`DC DNS lookup _domainconnect.${rootDomain}: ${raw || "(empty)"} (${Date.now() - t0}ms)`,
		);
		return parsed
			? `${parsed.host}${parsed.pathname.replace(/\/+$/, "")}`
			: null;
	} catch (error) {
		log.warn(
			`DC DNS lookup failed for _domainconnect.${rootDomain} (${Date.now() - t0}ms): ${error}`,
		);
		return null;
	}
}

/**
 * Fetch Domain Connect settings from the provider. `urlAPI` and `urlSyncUX`
 * come back vetted (see the SSRF note above); a settings document without a
 * usable `urlAPI` is treated as unsupported.
 */
export async function fetchDCSettings(
	dcHost: string,
	domain: string,
	transport: PinnedTransport = requestPinned,
): Promise<DCSettings | null> {
	const log = getLogger();
	const base = parseDCHost(dcHost);
	if (!base) return null;
	const url = `${base.origin}${base.pathname.replace(/\/+$/, "")}/v2/${encodeURIComponent(domain)}/settings`;
	const t0 = Date.now();
	try {
		const response = await providerGet(transport, url);
		if (response.status < 200 || response.status >= 300) {
			log.warn(
				`DC settings fetch failed: ${url} → HTTP ${response.status} (${Date.now() - t0}ms)`,
			);
			return null;
		}
		const raw = JSON.parse(response.body) as Record<string, unknown>;
		const urlAPI = vetProviderUrl(raw.urlAPI, base);
		if (!urlAPI) {
			log.warn(`DC settings from ${url} have an unsafe or missing urlAPI`);
			return null;
		}
		const settings: DCSettings = {
			providerId: String(raw.providerId ?? ""),
			providerName: String(raw.providerName ?? ""),
			providerDisplayName:
				typeof raw.providerDisplayName === "string"
					? raw.providerDisplayName
					: undefined,
			urlSyncUX: vetProviderUrl(raw.urlSyncUX, base) ?? undefined,
			urlAPI,
			width: typeof raw.width === "number" ? raw.width : undefined,
			height: typeof raw.height === "number" ? raw.height : undefined,
		};
		log.info(
			`DC settings fetch: ${url} → provider=${settings.providerDisplayName || settings.providerName} (${Date.now() - t0}ms)`,
		);
		return settings;
	} catch (error) {
		log.error(
			`DC settings fetch error: ${url} (${Date.now() - t0}ms): ${error}`,
		);
		return null;
	}
}

/**
 * Check if a provider has onboarded a specific template. `urlAPI` must
 * already be vetted by `fetchDCSettings`; the pinned client still refuses
 * private addresses and other ports.
 */
export async function checkTemplateSupport(
	urlAPI: string,
	providerId: string,
	serviceId: string,
	transport: PinnedTransport = requestPinned,
): Promise<boolean> {
	const log = getLogger();
	const url = `${urlAPI}/v2/domainTemplates/providers/${encodeURIComponent(providerId)}/services/${encodeURIComponent(serviceId)}`;
	const t0 = Date.now();
	try {
		const response = await providerGet(transport, url);
		const elapsed = Date.now() - t0;
		const ok = response.status >= 200 && response.status < 300;
		if (!ok) {
			log.warn(
				`DC template check failed: ${url} → HTTP ${response.status} (${elapsed}ms)`,
			);
		}
		log.info(
			`DC template check: ${providerId}/${serviceId} → HTTP ${response.status} (${elapsed}ms)`,
		);
		return ok;
	} catch (error) {
		log.error(
			`DC template check error: ${url} (${Date.now() - t0}ms): ${error}`,
		);
		return false;
	}
}
