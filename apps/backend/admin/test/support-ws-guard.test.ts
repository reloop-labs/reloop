/**
 * Support WebSocket hardening. Before: a socket authenticated once at
 * upgrade and stayed open forever, so a demoted, banned or signed-out admin
 * kept receiving every customer message through the lobby; there was no
 * per-user cap or idle timeout, and the customer's room received the admin
 * view of their own conversation.
 */
import { describe, expect, test } from "bun:test";
import {
	broadcastConversationUpdate,
	joinConversationRoom,
	removeClient,
	type SupportWsClient,
} from "@reloop/admin/routes/admin/support/support.rooms";
import {
	type SupportSession,
	SupportSocketRegistry,
	type TrackedSupportSocket,
	WS_POLICY_VIOLATION,
} from "@reloop/admin/routes/admin/support/support.ws-guard";

type Closed = { code: number; reason: string };

function socket(
	userId: string,
	isPlatformAdmin: boolean,
	lastActivityAt = 0,
): TrackedSupportSocket & { closed: Closed[] } {
	const closed: Closed[] = [];
	return {
		userId,
		isPlatformAdmin,
		headers: new Headers({ cookie: `session=${userId}` }),
		lastActivityAt,
		closed,
		close: (code, reason) => {
			closed.push({ code, reason });
		},
	};
}

function registry(
	sessions: Map<string, SupportSession | null | Error>,
	opts: { now?: number; maxSocketsPerUser?: number; idleMs?: number } = {},
) {
	return new SupportSocketRegistry({
		check: async (headers) => {
			const key = headers.get("cookie")?.replace("session=", "") ?? "";
			const value = sessions.get(key) ?? null;
			if (value instanceof Error) throw value;
			return value;
		},
		now: () => opts.now ?? 1_000,
		maxSocketsPerUser: opts.maxSocketsPerUser,
		idleMs: opts.idleMs ?? 60_000,
		reauthIntervalMs: 60 * 60_000,
	});
}

describe("SupportSocketRegistry", () => {
	test("caps open sockets per user", () => {
		const reg = registry(new Map(), { maxSocketsPerUser: 2 });
		expect(reg.add(socket("u1", false))).toBe(true);
		expect(reg.add(socket("u1", false))).toBe(true);
		expect(reg.add(socket("u1", false))).toBe(false);
		expect(reg.add(socket("u2", false))).toBe(true);
		expect(reg.countFor("u1")).toBe(2);
	});

	test("frees a slot when a socket is removed", () => {
		const reg = registry(new Map(), { maxSocketsPerUser: 1 });
		const first = socket("u1", false);
		reg.add(first);
		reg.remove(first);
		expect(reg.add(socket("u1", false))).toBe(true);
	});

	test("closes a demoted admin's socket on the next sweep", async () => {
		const sessions = new Map<string, SupportSession | null | Error>([
			["admin", { userId: "admin", isPlatformAdmin: false }],
		]);
		const reg = registry(sessions);
		const s = socket("admin", true, 1_000);
		reg.add(s);
		await reg.sweep();
		expect(s.closed).toEqual([
			{ code: WS_POLICY_VIOLATION, reason: "Session no longer valid" },
		]);
		expect(reg.countFor("admin")).toBe(0);
	});

	test("closes sockets whose session is gone (signed out or banned)", async () => {
		const reg = registry(new Map([["u1", null]]));
		const s = socket("u1", false, 1_000);
		reg.add(s);
		await reg.sweep();
		expect(s.closed).toHaveLength(1);
	});

	test("keeps sockets whose session still matches", async () => {
		const reg = registry(
			new Map([["u1", { userId: "u1", isPlatformAdmin: true }]]),
		);
		const s = socket("u1", true, 1_000);
		reg.add(s);
		await reg.sweep();
		expect(s.closed).toHaveLength(0);
		expect(reg.countFor("u1")).toBe(1);
	});

	test("keeps sockets when the auth backend errors (retried next sweep)", async () => {
		const reg = registry(new Map([["u1", new Error("redis down")]]));
		const s = socket("u1", false, 1_000);
		reg.add(s);
		await reg.sweep();
		expect(s.closed).toHaveLength(0);
	});

	test("closes sockets idle past the timeout without a session lookup", async () => {
		let lookups = 0;
		const reg = new SupportSocketRegistry({
			check: async () => {
				lookups += 1;
				return { userId: "u1", isPlatformAdmin: false };
			},
			now: () => 100_000,
			idleMs: 50_000,
			reauthIntervalMs: 60 * 60_000,
		});
		const idle = socket("u1", false, 10_000);
		reg.add(idle);
		await reg.sweep();
		expect(idle.closed).toEqual([
			{ code: WS_POLICY_VIOLATION, reason: "Idle timeout" },
		]);
		expect(lookups).toBe(0);
	});

	test("touch() keeps an active socket from idling out", async () => {
		let now = 0;
		const reg = new SupportSocketRegistry({
			check: async () => ({ userId: "u1", isPlatformAdmin: false }),
			now: () => now,
			idleMs: 50_000,
			reauthIntervalMs: 60 * 60_000,
		});
		const s = socket("u1", false, 0);
		reg.add(s);
		now = 40_000;
		reg.touch(s);
		now = 80_000;
		await reg.sweep();
		expect(s.closed).toHaveLength(0);
	});
});

describe("conversation room broadcast", () => {
	function client(isPlatformAdmin: boolean) {
		const sent: Record<string, unknown>[] = [];
		const c: SupportWsClient = {
			id: crypto.randomUUID(),
			readyState: 1,
			send: (data) => {
				sent.push(JSON.parse(data) as Record<string, unknown>);
			},
			isPlatformAdmin,
			joinedConversations: new Set(),
			inLobby: false,
		};
		return { c, sent };
	}

	test("sends the admin view only to admins in the room", () => {
		const conversationId = `conv_${crypto.randomUUID()}`;
		const customer = client(false);
		const admin = client(true);
		joinConversationRoom(conversationId, customer.c);
		joinConversationRoom(conversationId, admin.c);

		broadcastConversationUpdate({
			conversationId,
			conversationForAdmin: { view: "admin", internal: "notes" },
			conversationForUser: { view: "user" },
		});

		const toCustomer = customer.sent.find(
			(e) => e.type === "conversation_updated",
		);
		expect(toCustomer).toEqual({
			type: "conversation_updated",
			conversation: { view: "user" },
		});
		const toAdmin = admin.sent.find((e) => e.type === "conversation_updated");
		expect(toAdmin?.conversationAdmin).toEqual({
			view: "admin",
			internal: "notes",
		});

		removeClient(customer.c);
		removeClient(admin.c);
	});
});
