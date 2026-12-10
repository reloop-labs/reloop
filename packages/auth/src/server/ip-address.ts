import {
	type ClientIpPolicy,
	clientIpPolicyFromEnv,
} from "../middleware/client-ip";

/**
 * better-auth's client-IP settings, which key its login and sign-up rate
 * limits and fill `session.ipAddress`.
 *
 * better-auth 1.7 walks `ipAddressHeaders` in order and takes the first header
 * holding exactly one valid IP; without `trustedProxies` it rejects a
 * comma-separated chain outright. It never reads the socket. So the list may
 * only name headers our edge sets:
 *
 * - `x-forwarded-for`: Caddy replaces it with the address it saw, so behind
 *   one proxy (`TRUSTED_PROXY_HOPS=1`) it holds the single value that
 *   `clientIp` returns. A longer chain (more hops, or a client-written prefix
 *   that got through) resolves to no IP, which better-auth treats as one
 *   shared bucket per path: stricter, never a bypass. With
 *   `TRUSTED_PROXY_HOPS=0` there is no proxy and the header is the client's,
 *   so it is not read.
 * - `cf-connecting-ip`, first, only with `TRUST_CLOUDFLARE_HEADERS=true`.
 *
 * Anything else (`x-client-ip`, `x-real-ip`) passes through Caddy as the
 * client wrote it; listing it lets a caller pick a fresh rate-limit identity
 * on every request.
 */
export function authIpAddressOptions(
	policy: ClientIpPolicy = clientIpPolicyFromEnv(),
): { ipAddressHeaders: string[] } {
	const headers: string[] = [];
	if (policy.trustCloudflare) headers.push("cf-connecting-ip");
	if (policy.trustedProxyHops > 0) headers.push("x-forwarded-for");
	return { ipAddressHeaders: headers };
}
