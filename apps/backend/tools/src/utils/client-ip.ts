import { clientIp } from "@reloop/auth/middleware/client-ip";

/** The part of Elysia's `server` that knows the socket peer. */
export type PeerServer = {
	requestIP(request: Request): { address: string } | null;
};

/**
 * The client IP under the shared policy (`@reloop/auth`): the
 * X-Forwarded-For entry our proxy wrote, then the socket peer. Client-written
 * entries, x-real-ip and cf-connecting-ip are ignored. `fallback` when
 * neither gives an address.
 */
export function requestClientIp(
	request: Request,
	server: PeerServer | null | undefined,
	fallback: string,
): string {
	return (
		clientIp(request.headers, server?.requestIP(request)?.address) ?? fallback
	);
}
