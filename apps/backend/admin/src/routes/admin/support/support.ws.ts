import { createId } from "@paralleldrive/cuid2";
import { adminConfig } from "@reloop/admin/admin.config";
import { checkWebSocketOrigin } from "@reloop/admin/lib/request-origin";
import { authMiddleware } from "@reloop/admin/middleware/auth-middleware";
import { adminAllowedOrigins } from "@reloop/admin/middleware/origin-guard";
import {
	type ResolverDeps,
	resolveAuthRedis,
	resolveSupportSession,
} from "@reloop/auth/middleware";
import { resolveInternalBaseUrl } from "@reloop/auth/middleware/internal-base-url";
import { Elysia, t } from "elysia";
import { createError, log } from "evlog";
import {
	assertConversationAccess,
	createMessageController,
} from "./support.controllers";
import {
	broadcastConversationUpdate,
	joinConversationRoom,
	joinLobby,
	leaveConversationRoom,
	leaveLobby,
	removeClient,
	type SupportWsClient,
	sendToClient,
} from "./support.rooms";
import {
	type SupportSession,
	SupportSocketRegistry,
	type TrackedSupportSocket,
	WS_POLICY_VIOLATION,
} from "./support.ws-guard";

type ClientMessage =
	| { type: "join"; conversationId: string }
	| { type: "leave"; conversationId: string }
	| { type: "send"; conversationId: string; body: string }
	| { type: "join_lobby" }
	| { type: "leave_lobby" };

/**
 * Elysia builds a new ElysiaWS wrapper for every event, so state is keyed by
 * the underlying Bun socket (`ws.raw`), which is stable for the connection.
 */
const clientsByWs = new WeakMap<object, SupportWsClient>();
const trackedByWs = new WeakMap<object, TrackedSupportSocket>();

let sessionDeps: ResolverDeps | null = null;
function supportSessionDeps(): ResolverDeps {
	sessionDeps ??= {
		baseUrl: resolveInternalBaseUrl(adminConfig.BASE_URL),
		redis: resolveAuthRedis({
			baseUrl: adminConfig.BASE_URL,
			redisUrl: adminConfig.REDIS_URL,
			ttl: 5,
		}),
		ttl: 5,
	};
	return sessionDeps;
}

/** Re-resolves the session behind an open socket's upgrade cookie. */
async function checkSupportSession(
	headers: Headers,
): Promise<SupportSession | null> {
	const ctx = await resolveSupportSession(headers, supportSessionDeps());
	if (!ctx?.userId) return null;
	return { userId: ctx.userId, isPlatformAdmin: ctx.isPlatformAdmin };
}

export const supportSockets = new SupportSocketRegistry({
	check: checkSupportSession,
});

function parseClientMessage(raw: string | unknown): ClientMessage | null {
	try {
		const data = typeof raw === "string" ? (JSON.parse(raw) as unknown) : raw;
		if (!data || typeof data !== "object") return null;
		const msg = data as Record<string, unknown>;
		if (msg.type === "join" && typeof msg.conversationId === "string") {
			return { type: "join", conversationId: msg.conversationId };
		}
		if (msg.type === "leave" && typeof msg.conversationId === "string") {
			return { type: "leave", conversationId: msg.conversationId };
		}
		if (
			msg.type === "send" &&
			typeof msg.conversationId === "string" &&
			typeof msg.body === "string"
		) {
			return {
				type: "send",
				conversationId: msg.conversationId,
				body: msg.body,
			};
		}
		if (msg.type === "join_lobby") return { type: "join_lobby" };
		if (msg.type === "leave_lobby") return { type: "leave_lobby" };
		return null;
	} catch {
		return null;
	}
}

function getOrCreateClient(raw: {
	readyState: number;
	send: (data: string) => unknown;
}): SupportWsClient {
	const existing = clientsByWs.get(raw);
	if (existing) {
		existing.readyState = raw.readyState;
		return existing;
	}
	const client: SupportWsClient = {
		id: createId(),
		readyState: raw.readyState,
		send: (data: string) => {
			raw.send(data);
		},
		joinedConversations: new Set(),
		inLobby: false,
	};
	clientsByWs.set(raw, client);
	return client;
}

export const supportWsRoute = new Elysia().use(authMiddleware).ws("/ws", {
	authSupport: true,
	body: t.Unknown(),
	// The socket authenticates with the session cookie, which browsers attach
	// to a WebSocket handshake from any site (no CORS). Refuse foreign origins
	// before upgrading (cross-site WebSocket hijacking).
	beforeHandle({ request }) {
		const verdict = checkWebSocketOrigin(request.headers, adminAllowedOrigins);
		if (!verdict.ok) {
			throw createError({
				status: 403,
				message: "WebSocket origin not allowed",
				why: verdict.why,
				fix: "Open support chat from the Reloop console or dashboard",
			});
		}
	},
	async open(ws) {
		const userId = ws.data.userId as string | undefined;
		const isPlatformAdmin = Boolean(ws.data.isPlatformAdmin);
		const client = getOrCreateClient(ws.raw);

		if (!userId) {
			sendToClient(client, { type: "error", message: "Unauthorized" });
			ws.close(WS_POLICY_VIOLATION, "Unauthorized");
			return;
		}

		const tracked: TrackedSupportSocket = {
			userId,
			isPlatformAdmin,
			headers: ws.data.request.headers,
			lastActivityAt: Date.now(),
			close: (code, reason) => {
				removeClient(client);
				ws.close(code, reason);
			},
		};
		if (!supportSockets.add(tracked)) {
			sendToClient(client, {
				type: "error",
				message: "Too many open support connections",
			});
			ws.close(WS_POLICY_VIOLATION, "Too many connections");
			return;
		}
		trackedByWs.set(ws.raw, tracked);

		client.userId = userId;
		client.isPlatformAdmin = isPlatformAdmin;
		client.readyState = ws.readyState;

		if (isPlatformAdmin) {
			joinLobby(client);
		}

		sendToClient(client, {
			type: "ready",
			userId,
			isPlatformAdmin,
		});

		log.info({
			message: "[support-ws] Client connected",
			userId,
			isPlatformAdmin,
		});
	},
	async message(ws, message) {
		const tracked = trackedByWs.get(ws.raw);
		const client = clientsByWs.get(ws.raw);
		// Only sockets accepted in open() (authenticated, under the cap) may
		// act; identity and role come from the registry, which the periodic
		// session re-check keeps honest.
		if (!tracked || !client) {
			ws.close(WS_POLICY_VIOLATION, "Unauthorized");
			return;
		}
		client.readyState = ws.readyState;
		supportSockets.touch(tracked);
		const { userId, isPlatformAdmin } = tracked;

		const parsed = parseClientMessage(message);
		if (!parsed) {
			sendToClient(client, { type: "error", message: "Invalid message" });
			return;
		}

		if (parsed.type === "join_lobby") {
			if (!isPlatformAdmin) {
				sendToClient(client, {
					type: "error",
					message: "Admin privileges required for lobby",
				});
				return;
			}
			joinLobby(client);
			sendToClient(client, { type: "lobby_joined" });
			return;
		}

		if (parsed.type === "leave_lobby") {
			leaveLobby(client);
			sendToClient(client, { type: "lobby_left" });
			return;
		}

		if (parsed.type === "join") {
			const conversation = await assertConversationAccess({
				conversationId: parsed.conversationId,
				userId,
				isPlatformAdmin,
			});
			if (!conversation) {
				sendToClient(client, {
					type: "error",
					message: "Conversation not found or access denied",
				});
				return;
			}
			joinConversationRoom(parsed.conversationId, client);
			sendToClient(client, {
				type: "joined",
				conversationId: parsed.conversationId,
			});
			return;
		}

		if (parsed.type === "leave") {
			leaveConversationRoom(parsed.conversationId, client);
			sendToClient(client, {
				type: "left",
				conversationId: parsed.conversationId,
			});
			return;
		}

		if (parsed.type === "send") {
			try {
				const result = await createMessageController({
					conversationId: parsed.conversationId,
					senderUserId: userId,
					senderRole: isPlatformAdmin ? "admin" : "user",
					body: parsed.body,
					isPlatformAdmin,
				});

				broadcastConversationUpdate({
					conversationId: parsed.conversationId,
					conversationForAdmin: result.conversationForAdmin,
					conversationForUser: result.conversationForUser,
					message: result.message,
				});
			} catch (error) {
				const errMessage =
					error &&
					typeof error === "object" &&
					"message" in error &&
					typeof (error as { message: unknown }).message === "string"
						? (error as { message: string }).message
						: "Failed to send message";
				sendToClient(client, { type: "error", message: errMessage });
			}
		}
	},
	close(ws) {
		const client = clientsByWs.get(ws.raw);
		if (client) {
			removeClient(client);
			clientsByWs.delete(ws.raw);
		}
		const tracked = trackedByWs.get(ws.raw);
		if (tracked) {
			supportSockets.remove(tracked);
			trackedByWs.delete(ws.raw);
		}
		log.info({
			message: "[support-ws] Client disconnected",
			userId: client?.userId,
		});
	},
});
