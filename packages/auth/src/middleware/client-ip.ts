import { isIP } from "node:net";

/**
 * The client IP address, for rate limits, the failed-authentication throttle
 * and audit logs. Port of `reloop_service::middleware::client_ip`; both must
 * return the same string for the same request, because the result is part of
 * shared Redis keys (`rl:api:ip:<ip>`).
 *
 * Rule:
 * 1. With `TRUST_CLOUDFLARE_HEADERS=true`, a valid `cf-connecting-ip` wins.
 *    Only set this when the origin accepts traffic from Cloudflare alone
 *    (firewall or authenticated origin pulls): otherwise anyone can send the
 *    header and pick their own IP.
 * 2. Otherwise `x-forwarded-for`, counted from the right: our edge proxy
 *    appends (Traefik) or overwrites (Caddy, `header_up X-Forwarded-For
 *    {remote}`) the address it saw, so the right-most entry is the one we can
 *    trust and anything to its left was written by the client.
 *    `TRUSTED_PROXY_HOPS` (default 1) is the number of proxies in front of the
 *    service; the client is the entry that many places from the right (the
 *    left-most one when the header is shorter). `0` ignores the header.
 * 3. When that entry is missing or not an IP address, the socket peer.
 *
 * `x-real-ip` is never read: no proxy in front of Reloop sets it, so it would
 * only ever carry what the client wrote.
 *
 * Addresses are normalized so both runtimes agree: an optional port is
 * dropped, IPv4-mapped IPv6 (`::ffff:1.2.3.4`) becomes IPv4, and IPv6 is
 * printed in RFC 5952 form.
 */
export type ClientIpPolicy = {
	/** Proxies in front of the service that append to `x-forwarded-for`. */
	trustedProxyHops: number;
	/** Honour `cf-connecting-ip` (only safe behind Cloudflare alone). */
	trustCloudflare: boolean;
};

export const DEFAULT_CLIENT_IP_POLICY: ClientIpPolicy = {
	trustedProxyHops: 1,
	trustCloudflare: false,
};

/**
 * `TRUSTED_PROXY_HOPS` (1) and `TRUST_CLOUDFLARE_HEADERS` (false; only the
 * value `true`, ignoring case, enables it).
 */
export function clientIpPolicyFromEnv(
	env: Record<string, string | undefined> = process.env,
): ClientIpPolicy {
	const hops = env.TRUSTED_PROXY_HOPS?.trim() ?? "";
	return {
		trustedProxyHops: /^\d+$/.test(hops)
			? Number(hops)
			: DEFAULT_CLIENT_IP_POLICY.trustedProxyHops,
		trustCloudflare:
			env.TRUST_CLOUDFLARE_HEADERS?.trim().toLowerCase() === "true",
	};
}

const MAPPED_V4 = /^::ffff:([0-9a-f]{1,4}):([0-9a-f]{1,4})$/;

function canonicalV6(value: string): string | undefined {
	let host: string;
	try {
		host = new URL(`http://[${value}]/`).hostname.slice(1, -1);
	} catch {
		return undefined;
	}
	const mapped = MAPPED_V4.exec(host);
	if (!mapped?.[1] || !mapped[2]) return host;
	const hi = Number.parseInt(mapped[1], 16);
	const lo = Number.parseInt(mapped[2], 16);
	return `${hi >> 8}.${hi & 255}.${lo >> 8}.${lo & 255}`;
}

const validPort = (port: string) => /^\d{1,5}$/.test(port) && +port <= 65535;

/**
 * An IP address from a header value: trimmed, port dropped, IPv4-mapped IPv6
 * unwrapped. `undefined` when it is not an address.
 */
export function parseIp(raw: string): string | undefined {
	const value = raw.trim();
	if (value.includes("%")) return undefined;
	const kind = isIP(value);
	if (kind === 4) return value;
	if (kind === 6) return canonicalV6(value);

	const bracketed = /^\[([^\]]+)\](?::(\d+))?$/.exec(value);
	if (bracketed?.[1]) {
		if (bracketed[2] !== undefined && !validPort(bracketed[2])) {
			return undefined;
		}
		return isIP(bracketed[1]) === 6 ? canonicalV6(bracketed[1]) : undefined;
	}
	const withPort = /^([\d.]+):(\d+)$/.exec(value);
	if (withPort?.[1] && withPort[2] && validPort(withPort[2])) {
		return isIP(withPort[1]) === 4 ? withPort[1] : undefined;
	}
	return undefined;
}

function forwarded(
	headers: Headers,
	policy: ClientIpPolicy,
): string | undefined {
	if (policy.trustedProxyHops <= 0) return undefined;
	// Headers joins repeated lines with ", ", as RFC 9110 5.3 allows.
	const header = headers.get("x-forwarded-for");
	if (header === null) return undefined;
	const chain = header.split(",");
	const entry = chain[Math.max(0, chain.length - policy.trustedProxyHops)];
	return entry === undefined ? undefined : parseIp(entry);
}

let envPolicy: ClientIpPolicy | undefined;

function policyFromEnvOnce(): ClientIpPolicy {
	envPolicy ??= clientIpPolicyFromEnv();
	return envPolicy;
}

/**
 * The client IP for a request, or `undefined` when neither the trusted
 * headers nor the socket give one. `peerIp` is the socket address
 * (`server?.requestIP(request)?.address` in Elysia). The policy defaults to
 * the environment, read once per process.
 */
export function clientIp(
	headers: Headers,
	peerIp: string | null | undefined,
	policy: ClientIpPolicy = policyFromEnvOnce(),
): string | undefined {
	if (policy.trustCloudflare) {
		const cf = headers.get("cf-connecting-ip");
		const ip = cf === null ? undefined : parseIp(cf);
		if (ip) return ip;
	}
	return forwarded(headers, policy) ?? (peerIp ? parseIp(peerIp) : undefined);
}
