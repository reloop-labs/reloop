import dns from "node:dns";
import net from "node:net";

/**
 * SSRF guard for outbound requests to customer-controlled URLs.
 *
 * Every address is parsed into raw bytes and classified, so alternate
 * spellings of the same host cannot slip past string prefix checks:
 * `::ffff:7f00:1`, `64:ff9b::a9fe:a9fe`, `2002:7f00:1::`, `2130706433` and
 * `0x7f.1` are all judged by the IPv4 address they actually reach.
 *
 * IPv6 is allow-listed: only global unicast (2000::/3) is public, minus the
 * special-purpose blocks inside it. Anything we cannot parse is blocked.
 */

/** How an address may be used as an outbound target. */
export type IpClass =
	/** Routable on the public internet. */
	| "public"
	/** Loopback / RFC 1918 / unique-local: reachable only with `allowPrivate`. */
	| "private"
	/** Never a valid target (metadata, link-local, multicast, reserved...). */
	| "blocked"
	/** Not an IP address at all. */
	| "invalid";

/** Parse a canonical dotted-quad IPv4 address (`a.b.c.d`, decimal only). */
function parseIPv4Strict(ip: string): number[] | null {
	if (!net.isIPv4(ip)) return null;
	const parts = ip.split(".").map(Number);
	return parts.length === 4 ? parts : null;
}

/**
 * Parse an IPv4 literal the way `inet_aton` and the WHATWG URL parser do:
 * 1-4 parts, each decimal, octal (`0` prefix) or hex (`0x` prefix), with the
 * last part filling the remaining bytes. `2130706433`, `0x7f.1`, `127.1` and
 * `0177.0.0.1` all mean 127.0.0.1, and getaddrinfo would happily connect to
 * them, so the guard has to understand them too. Returns dotted-quad or null.
 */
export function parseIPv4Literal(input: string): string | null {
	const host = input.endsWith(".") ? input.slice(0, -1) : input;
	if (host === "") return null;
	const parts = host.split(".");
	if (parts.length > 4) return null;
	const nums: number[] = [];
	for (const part of parts) {
		let n: number;
		if (/^0x[0-9a-f]*$/i.test(part)) {
			n = part.length === 2 ? 0 : Number.parseInt(part.slice(2), 16);
		} else if (/^0[0-7]+$/.test(part)) {
			n = Number.parseInt(part.slice(1), 8);
		} else if (/^(0|[1-9][0-9]*)$/.test(part)) {
			n = Number(part);
		} else {
			return null;
		}
		if (!Number.isSafeInteger(n)) return null;
		nums.push(n);
	}
	const last = nums.pop() as number;
	if (nums.some((n) => n > 255)) return null;
	if (last >= 256 ** (4 - nums.length)) return null;
	let value = last;
	nums.forEach((n, i) => {
		value += n * 256 ** (3 - i);
	});
	return [24, 16, 8, 0]
		.map((shift) => Math.floor(value / 2 ** shift) % 256)
		.join(".");
}

/** Parse an IPv6 address (incl. embedded dotted IPv4 tail) into 16 bytes. */
function parseIPv6(ip: string): number[] | null {
	// Zone ids (`fe80::1%eth0`) only make sense for link-local; refuse them.
	if (ip.includes("%") || !net.isIPv6(ip)) return null;
	let text = ip.toLowerCase();
	const tail: number[] = [];
	const lastColon = text.lastIndexOf(":");
	const maybeV4 = text.slice(lastColon + 1);
	if (maybeV4.includes(".")) {
		const v4 = parseIPv4Strict(maybeV4);
		if (!v4) return null;
		tail.push(...v4);
		text = text.slice(0, lastColon + 1);
		// `::1.2.3.4` leaves `::`, `a::1.2.3.4` leaves `a::`, `a:b:...:1.2.3.4` leaves `...:`
		if (text.endsWith(":") && !text.endsWith("::")) text = text.slice(0, -1);
	}
	const groupsNeeded = 8 - tail.length / 2;
	const [head = "", rest] = text.split("::");
	const headGroups = head === "" ? [] : head.split(":");
	const restGroups = rest === undefined || rest === "" ? [] : rest.split(":");
	let groups: string[];
	if (rest === undefined) {
		groups = headGroups;
	} else {
		const fill = groupsNeeded - headGroups.length - restGroups.length;
		if (fill < 0) return null;
		groups = [...headGroups, ...Array<string>(fill).fill("0"), ...restGroups];
	}
	if (groups.length !== groupsNeeded) return null;
	const bytes: number[] = [];
	for (const g of groups) {
		if (!/^[0-9a-f]{1,4}$/.test(g)) return null;
		const n = Number.parseInt(g, 16);
		bytes.push(n >> 8, n & 0xff);
	}
	bytes.push(...tail);
	return bytes.length === 16 ? bytes : null;
}

function classifyIPv4(b: number[]): IpClass {
	const [a = 0, c = 0, d = 0] = b;
	// Private: reachable only when the caller explicitly allows it.
	if (a === 10 || a === 127) return "private";
	if (a === 172 && c >= 16 && c <= 31) return "private";
	if (a === 192 && c === 168) return "private";
	// Always blocked (IANA IPv4 special-purpose registry).
	if (a === 0) return "blocked"; // "this network"; 0.0.0.0 hits localhost
	if (a === 100 && c >= 64 && c <= 127) return "blocked"; // CGNAT
	if (a === 169 && c === 254) return "blocked"; // link-local, cloud metadata
	if (a === 192 && c === 0 && (d === 0 || d === 2)) return "blocked"; // IETF, TEST-NET-1
	if (a === 192 && c === 88 && d === 99) return "blocked"; // 6to4 relay anycast
	if (a === 198 && (c === 18 || c === 19)) return "blocked"; // benchmarking
	if (a === 198 && c === 51 && d === 100) return "blocked"; // TEST-NET-2
	if (a === 203 && c === 0 && d === 113) return "blocked"; // TEST-NET-3
	if (a >= 224) return "blocked"; // multicast, reserved, broadcast
	return "public";
}

function classifyIPv6(b: number[]): IpClass {
	const word = (i: number): number =>
		((b[i * 2] ?? 0) << 8) | (b[i * 2 + 1] ?? 0);
	const zeroUpTo = (n: number): boolean => b.slice(0, n).every((x) => x === 0);
	const v4At = (i: number): IpClass => classifyIPv4(b.slice(i, i + 4));

	if (zeroUpTo(15)) return b[15] === 1 ? "private" : "blocked"; // ::1 / ::
	// IPv4-mapped ::ffff:a.b.c.d (any spelling, e.g. ::ffff:7f00:1).
	if (zeroUpTo(10) && word(5) === 0xffff) return v4At(12);
	// Deprecated IPv4-compatible ::a.b.c.d and SIIT ::ffff:0:a.b.c.d. Nothing
	// legitimate uses them and some stacks route them to IPv4: block outright.
	if (zeroUpTo(12)) return "blocked";
	if (zeroUpTo(8) && word(4) === 0xffff && word(5) === 0) return "blocked";
	// NAT64 well-known prefix 64:ff9b::/96 reaches the embedded IPv4.
	if (
		word(0) === 0x64 &&
		word(1) === 0xff9b &&
		[2, 3, 4, 5].every((i) => word(i) === 0)
	) {
		return v4At(12);
	}
	// Local-use NAT64 64:ff9b:1::/48: the embedding is operator-defined.
	if (word(0) === 0x64 && word(1) === 0xff9b) return "blocked";
	// 6to4 2002:AABB:CCDD::/48 tunnels to the embedded IPv4.
	if (word(0) === 0x2002) {
		const v4 = v4At(2);
		return v4 === "public" ? "public" : "blocked";
	}
	// 2001::/23 is IETF protocol assignments: Teredo (2001::/32, which
	// embeds an obfuscated IPv4), benchmarking, ORCHID... none are endpoints.
	if (word(0) === 0x2001 && word(1) < 0x200) return "blocked";
	if (word(0) === 0x2001 && word(1) === 0x0db8) return "blocked"; // documentation
	if (word(0) === 0x3fff && word(1) < 0x1000) return "blocked"; // documentation (3fff::/20)
	if ((b[0] ?? 0) >> 1 === 0x7e) return "private"; // fc00::/7 unique-local
	// Allow-list: only global unicast 2000::/3 is public. This covers
	// fe80::/10 link-local, fec0::/10 site-local, ff00::/8 multicast,
	// 100::/64 discard and every future special-purpose block.
	if ((b[0] ?? 0) >> 5 !== 0b001) return "blocked";
	return "public";
}

/**
 * Classify an IP address string (IPv4 dotted-quad or any IPv6 spelling).
 * Non-canonical IPv4 forms are not accepted here; hostnames go through
 * {@link resolvePublicTarget}, which normalizes them first.
 */
export function classifyIP(ip: string): IpClass {
	const unbracketed = ip.replace(/^\[|\]$/g, "");
	const v4 = parseIPv4Strict(unbracketed);
	if (v4) return classifyIPv4(v4);
	const v6 = parseIPv6(unbracketed);
	if (v6) return classifyIPv6(v6);
	return "invalid";
}

/** True for loopback/RFC 1918/unique-local addresses (and unparseable input). */
export function isPrivateNetworkIP(ip: string): boolean {
	const c = classifyIP(ip);
	return c === "private" || c === "invalid";
}

/** True for addresses that are never a valid target (and unparseable input). */
export function isAlwaysBlockedIP(ip: string): boolean {
	const c = classifyIP(ip);
	return c === "blocked" || c === "invalid";
}

export function isPrivateOrBlockedIP(ip: string): boolean {
	return classifyIP(ip) !== "public";
}

function isBlockedForTarget(ip: string, allowPrivate: boolean): boolean {
	const c = classifyIP(ip);
	if (c === "public") return false;
	return !(allowPrivate && c === "private");
}

/**
 * Local-development opt-out for the private-network check.
 *
 * SSRF protection is on everywhere by default (an unset or mistyped
 * NODE_ENV must not turn it off). Set `SSRF_ALLOW_PRIVATE=true` to let a
 * dev stack reach loopback/RFC 1918 hosts, plain http and any port. The
 * opt-out is ignored when NODE_ENV=production, and metadata, link-local and
 * other always-blocked ranges stay blocked even with it.
 */
export function isSsrfPrivateAllowedByEnv(
	env: Record<string, string | undefined> = process.env,
): boolean {
	return env.SSRF_ALLOW_PRIVATE === "true" && env.NODE_ENV !== "production";
}

export type ResolvedTarget = {
	hostname: string;
	pinnedIp: string;
	allIps: string[];
	family: 4 | 6;
};

/**
 * Resolve `hostname` and verify every address is a permitted target. The
 * caller must connect to `pinnedIp` (not re-resolve the name), otherwise a
 * DNS-rebinding server can answer differently the second time.
 * `requestPinned` does this for HTTP.
 *
 * `allowPrivate` defaults to {@link isSsrfPrivateAllowedByEnv}.
 */
export async function resolvePublicTarget(
	hostname: string,
	options?: { allowPrivate?: boolean },
): Promise<ResolvedTarget> {
	hostname = hostname.replace(/^\[|\]$/g, "");
	const allowPrivate = options?.allowPrivate ?? isSsrfPrivateAllowedByEnv();
	const blocked = (ip: string): SsrfBlockedError =>
		new SsrfBlockedError(
			`Outbound request to private/local IP address ${ip} is blocked`,
		);

	if (hostname === "") {
		throw new SsrfBlockedError("Outbound request has no host");
	}

	// IP literals never touch DNS. Numeric IPv4 shorthands (2130706433,
	// 0x7f.1) are normalized first: getaddrinfo would accept them as-is.
	const literal = net.isIP(hostname)
		? hostname
		: (parseIPv4Literal(hostname) ??
			(hostname.includes(":") ? hostname : null));
	if (literal !== null) {
		if (isBlockedForTarget(literal, allowPrivate)) throw blocked(literal);
		return {
			hostname,
			pinnedIp: literal,
			allIps: [literal],
			family: net.isIPv6(literal) ? 6 : 4,
		};
	}

	const results = await dns.promises.lookup(hostname, { all: true });
	if (results.length === 0) {
		throw new SsrfBlockedError(
			`DNS lookup returned no addresses for ${hostname}`,
		);
	}

	// Every answer must pass, not just the one we pin: otherwise a resolver
	// that mixes a public and a private record is a coin flip away from SSRF.
	const ips = results.map((r) => r.address);
	for (const ip of ips) {
		if (isBlockedForTarget(ip, allowPrivate)) throw blocked(ip);
	}

	const first = results[0];
	if (!first) {
		throw new SsrfBlockedError(
			`DNS lookup returned no addresses for ${hostname}`,
		);
	}

	const pinned =
		allowPrivate && results.some((r) => r.family === 4)
			? (results.find((r) => r.family === 4) ?? first)
			: first;

	return {
		hostname,
		pinnedIp: pinned.address,
		allIps: ips,
		family: pinned.family === 6 ? 6 : 4,
	};
}

export class SsrfBlockedError extends Error {
	readonly code = "SSRF_BLOCKED" as const;

	constructor(message: string) {
		super(message);
		this.name = "SsrfBlockedError";
	}
}
