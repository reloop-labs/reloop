import dns from "node:dns/promises";
import { isBlockedHostname, isPrivateOrBlockedIP } from "./ssrf";

/**
 * Resolver pinned to public recursive resolvers. The tools answer questions
 * about the public internet, so they must never use the container's system
 * resolver: inside Docker/k8s it also answers for internal names
 * (`redis`, `*.svc.cluster.local`) and would leak their addresses.
 */
export const publicResolver = new dns.Resolver({ timeout: 2000, tries: 2 });
publicResolver.setServers(["1.1.1.1", "1.0.0.1", "8.8.8.8", "8.8.4.4"]);

export type Ipv4Resolver = {
	resolve4(hostname: string): Promise<string[]>;
};

/**
 * A records for `hostname` from public DNS, with every private, reserved or
 * special-purpose address removed so internal addresses are never returned
 * to a caller or connected to.
 */
export async function resolvePublicIpv4(
	hostname: string,
	resolver: Ipv4Resolver = publicResolver,
): Promise<string[]> {
	if (isBlockedHostname(hostname)) return [];
	try {
		const ips = await resolver.resolve4(hostname);
		return ips.filter((ip) => !isPrivateOrBlockedIP(ip));
	} catch {
		return [];
	}
}
