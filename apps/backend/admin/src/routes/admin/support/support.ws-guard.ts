/**
 * Limits and live re-authorisation for the support WebSocket.
 *
 * A socket is authenticated once, at upgrade. Without this module it would
 * stay open (and an admin socket would keep receiving every customer's
 * messages through the lobby) after the user signs out, is banned, or loses
 * the platform-admin role. The registry re-checks every socket's session on
 * a timer and closes the ones that no longer match.
 */

/**
 * Largest frame Bun accepts on the socket. A message body is capped at 4000
 * characters (createMessageController); 4000 three-byte characters plus the
 * JSON envelope fit comfortably.
 */
export const SUPPORT_WS_MAX_PAYLOAD_BYTES = 24 * 1024;

/** Bun drops a peer that has sent nothing (not even a pong) for this long. */
export const SUPPORT_WS_TRANSPORT_IDLE_SECONDS = 120;

/** Open support sockets one user may hold (tabs, console + dashboard). */
export const SUPPORT_WS_MAX_SOCKETS_PER_USER = 8;

/** Close a socket whose client has sent no message for this long. */
export const SUPPORT_WS_IDLE_MS = 30 * 60_000;

/** How often every open socket's session and role are re-checked. */
export const SUPPORT_WS_REAUTH_INTERVAL_MS = 30_000;

/** Close code for policy violations (RFC 6455). */
export const WS_POLICY_VIOLATION = 1008;

export type SupportSession = { userId: string; isPlatformAdmin: boolean };

/** Resolves the session behind the upgrade request's cookie, or null. */
export type SupportSessionCheck = (
	headers: Headers,
) => Promise<SupportSession | null>;

export type TrackedSupportSocket = {
	userId: string;
	isPlatformAdmin: boolean;
	/** Headers of the upgrade request; the cookie is re-validated from them. */
	headers: Headers;
	lastActivityAt: number;
	close: (code: number, reason: string) => void;
};

export type SupportSocketRegistryOptions = {
	check: SupportSessionCheck;
	maxSocketsPerUser?: number;
	idleMs?: number;
	reauthIntervalMs?: number;
	now?: () => number;
};

export class SupportSocketRegistry {
	private readonly byUser = new Map<string, Set<TrackedSupportSocket>>();
	private readonly check: SupportSessionCheck;
	private readonly maxSocketsPerUser: number;
	private readonly idleMs: number;
	private readonly reauthIntervalMs: number;
	private readonly now: () => number;
	private timer: ReturnType<typeof setInterval> | null = null;
	private sweeping = false;

	constructor(options: SupportSocketRegistryOptions) {
		this.check = options.check;
		this.maxSocketsPerUser =
			options.maxSocketsPerUser ?? SUPPORT_WS_MAX_SOCKETS_PER_USER;
		this.idleMs = options.idleMs ?? SUPPORT_WS_IDLE_MS;
		this.reauthIntervalMs =
			options.reauthIntervalMs ?? SUPPORT_WS_REAUTH_INTERVAL_MS;
		this.now = options.now ?? Date.now;
	}

	/** Registers a socket; false when the user is already at the cap. */
	add(socket: TrackedSupportSocket): boolean {
		let sockets = this.byUser.get(socket.userId);
		if (!sockets) {
			sockets = new Set();
			this.byUser.set(socket.userId, sockets);
		}
		if (sockets.size >= this.maxSocketsPerUser) return false;
		sockets.add(socket);
		this.ensureTimer();
		return true;
	}

	remove(socket: TrackedSupportSocket): void {
		const sockets = this.byUser.get(socket.userId);
		if (!sockets) return;
		sockets.delete(socket);
		if (sockets.size === 0) this.byUser.delete(socket.userId);
		if (this.byUser.size === 0) this.stopTimer();
	}

	touch(socket: TrackedSupportSocket): void {
		socket.lastActivityAt = this.now();
	}

	countFor(userId: string): number {
		return this.byUser.get(userId)?.size ?? 0;
	}

	/**
	 * Closes idle sockets, then re-resolves every remaining socket's session.
	 * A socket is closed when the session is gone (signed out, expired,
	 * banned), now belongs to someone else, or its platform-admin flag
	 * changed: a demoted admin must leave the lobby at once, and a promoted
	 * user reconnects to get the admin view.
	 */
	async sweep(): Promise<void> {
		if (this.sweeping) return;
		this.sweeping = true;
		try {
			const now = this.now();
			const live: TrackedSupportSocket[] = [];
			for (const sockets of this.byUser.values()) {
				for (const socket of sockets) {
					if (now - socket.lastActivityAt > this.idleMs) {
						this.closeAndRemove(socket, "Idle timeout");
					} else {
						live.push(socket);
					}
				}
			}

			await Promise.all(
				live.map(async (socket) => {
					let session: SupportSession | null;
					try {
						session = await this.check(socket.headers);
					} catch {
						// Auth backend unreachable: keep the socket; the next sweep
						// retries. Failing closed here would drop every chat at once
						// on a Redis blip.
						return;
					}
					if (
						!session ||
						session.userId !== socket.userId ||
						session.isPlatformAdmin !== socket.isPlatformAdmin
					) {
						this.closeAndRemove(socket, "Session no longer valid");
					}
				}),
			);
		} finally {
			this.sweeping = false;
		}
	}

	private closeAndRemove(socket: TrackedSupportSocket, reason: string): void {
		this.remove(socket);
		try {
			socket.close(WS_POLICY_VIOLATION, reason);
		} catch {
			// already closed
		}
	}

	private ensureTimer(): void {
		if (this.timer) return;
		this.timer = setInterval(() => {
			void this.sweep();
		}, this.reauthIntervalMs);
		// Never keep the process alive just for this timer.
		this.timer.unref?.();
	}

	private stopTimer(): void {
		if (!this.timer) return;
		clearInterval(this.timer);
		this.timer = null;
	}
}
