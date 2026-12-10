import dns from "node:dns";
import net from "node:net";
import { isPrivateOrBlockedIP as sharedIsPrivateOrBlockedIP } from "@reloop/webhook-delivery";

/**
 * Expand an IPv6 address (any textual form, including an embedded dotted
 * IPv4 tail) into its eight 16-bit groups. Returns null when it isn't IPv6.
 */
function ipv6Groups(ip: string): number[] | null {
	if (!net.isIPv6(ip)) return null;
	let text = ip.toLowerCase().split("%")[0] ?? "";

	// A dotted IPv4 tail (::ffff:1.2.3.4, ::1.2.3.4) becomes two hex groups.
	const lastColon = text.lastIndexOf(":");
	const tail = text.slice(lastColon + 1);
	if (net.isIPv4(tail)) {
		const [a = 0, b = 0, c = 0, d = 0] = tail.split(".").map(Number);
		text = `${text.slice(0, lastColon + 1)}${((a << 8) | b).toString(16)}:${((c << 8) | d).toString(16)}`;
	}

	const [head = "", rest] = text.split("::");
	const headParts = head ? head.split(":") : [];
	const tailParts = rest ? rest.split(":") : [];
	const missing =
		rest === undefined ? 0 : 8 - headParts.length - tailParts.length;
	const parts = [...headParts, ...Array(missing).fill("0"), ...tailParts];
	if (parts.length !== 8) return null;
	return parts.map((part) => Number.parseInt(part, 16));
}

function embeddedIpv4(groups: number[], from: number): string {
	const hi = groups[from] ?? 0;
	const lo = groups[from + 1] ?? 0;
	return `${hi >> 8}.${hi & 0xff}.${lo >> 8}.${lo & 0xff}`;
}

/**
 * Special-purpose ranges the shared guard in `@reloop/webhook-delivery` did
 * not cover when this was written (IANA special-purpose registry). Kept here
 * as defense in depth so the tools never connect to them even while the
 * shared guard catches up; harmless once it does.
 */
function isExtraSpecialPurpose(ip: string): boolean {
	if (net.isIPv4(ip)) {
		const [a = 0, b = 0, c = 0] = ip.split(".").map(Number);
		if (a === 0 || a === 127 || a >= 224) return true;
		// 192.0.0.0/24 IETF protocol assignments, 192.88.99.0/24 6to4 relay anycast.
		if (a === 192 && b === 0 && c === 0) return true;
		if (a === 192 && b === 88 && c === 99) return true;
		return false;
	}

	const groups = ipv6Groups(ip);
	if (!groups) return true;
	const [g0 = 0, g1 = 0, g2 = 0, g3 = 0, g4 = 0, g5 = 0] = groups;
	const upperZero = g0 === 0 && g1 === 0 && g2 === 0 && g3 === 0 && g4 === 0;

	// ::/96 (unspecified, loopback, deprecated IPv4-compatible ::a.b.c.d) and
	// ::ffff:0:0/96 (IPv4-mapped, in any spelling, e.g. ::ffff:7f00:1).
	if (upperZero && g5 === 0) return true;
	if (upperZero && g5 === 0xffff) {
		return isPrivateOrBlockedIP(embeddedIpv4(groups, 6));
	}
	// 64:ff9b::/96 and 64:ff9b:1::/48 NAT64: they reach any IPv4, private included.
	if (g0 === 0x64 && g1 === 0xff9b) return true;
	// 100::/64 discard-only.
	if (g0 === 0x100 && g1 === 0 && g2 === 0 && g3 === 0) return true;
	// 2001::/32 Teredo and 2002::/16 6to4 tunnel to arbitrary IPv4.
	if (g0 === 0x2001 && g1 === 0) return true;
	if (g0 === 0x2002) return true;
	// fc00::/7 unique local, fe80::/10 link-local, fec0::/10 site-local, ff00::/8 multicast.
	if ((g0 & 0xfe00) === 0xfc00) return true;
	if ((g0 & 0xffc0) === 0xfe80) return true;
	if ((g0 & 0xffc0) === 0xfec0) return true;
	if ((g0 & 0xff00) === 0xff00) return true;
	return false;
}

/**
 * True when the tools must never connect to (or report) this address. Uses
 * the platform-wide guard and adds the special-purpose ranges above.
 */
export function isPrivateOrBlockedIP(ip: string): boolean {
	if (!net.isIP(ip)) return true;
	return sharedIsPrivateOrBlockedIP(ip) || isExtraSpecialPurpose(ip);
}

const BLOCKED_HOSTS = new Set([
	"localhost",
	"localhost.localdomain",
	"metadata.google.internal",
	"metadata",
]);

// Names that only resolve inside a private network (Docker, k8s, mDNS, home LANs).
const PRIVATE_SUFFIXES = [
	".localhost",
	".internal",
	".local",
	".localdomain",
	".home.arpa",
	".lan",
	".intranet",
	".corp",
	".private",
];

export function isBlockedHostname(hostname: string): boolean {
	const host = hostname
		.trim()
		.toLowerCase()
		.replace(/^\[|\]$/g, "")
		.replace(/\.$/, "");
	if (!host) return true;
	if (net.isIP(host)) return isPrivateOrBlockedIP(host);
	if (BLOCKED_HOSTS.has(host)) return true;
	if (PRIVATE_SUFFIXES.some((suffix) => host.endsWith(suffix))) return true;
	// A single label ("redis", "postgres") is a container or search-domain name.
	if (!host.includes(".")) return true;
	return false;
}

export type HostnameLookup = (
	hostname: string,
) => Promise<ReadonlyArray<{ address: string; family?: number }>>;

export async function hostnameResolvesPublic(
	hostname: string,
	lookup: HostnameLookup = (name) => dns.promises.lookup(name, { all: true }),
): Promise<boolean> {
	if (net.isIP(hostname)) return !isPrivateOrBlockedIP(hostname);
	if (isBlockedHostname(hostname)) return false;

	const results = await lookup(hostname);
	if (results.length === 0) return false;
	return results.every((entry) => !isPrivateOrBlockedIP(entry.address));
}
