import {
	beforeEach,
	describe,
	expect,
	mock,
	setSystemTime,
	test,
} from "bun:test";
import { createFakeDb, type RecordedQuery } from "./helpers/fake-db";

const noopLogger = {
	info: () => {},
	warn: () => {},
	error: () => {},
	set: () => {},
};
const realEvlogElysia = await import("evlog/elysia");
mock.module("evlog/elysia", () => ({
	...realEvlogElysia,
	useLogger: () => noopLogger,
}));

const unsubscribed: string[] = [];
mock.module("@be/contacts/routes/preferences/unsubscribe.helpers", () => ({
	unsubscribeMainList: async ({ contactId }: { contactId: string }) => {
		unsubscribed.push(contactId);
		return { found: true, changed: true };
	},
	unenrollAllChannels: async () => 0,
}));

const { oneClickUnsubscribeController } = await import(
	"@be/contacts/routes/preferences/one-click/one-click.controllers"
);
const { CONTACT_MAX, INVALID_PER_IP_MAX } = await import(
	"@be/contacts/routes/preferences/one-click/one-click.limits"
);
const { signToken, verifyToken } = await import(
	"@be/contacts/routes/preferences/token.utils"
);
const { signExportDownloadToken } = await import(
	"@be/contacts/routes/contact/export-contacts/export-token.utils"
);

const counts = new Map<string, number>();
const store = {
	increment: async (key: string) => {
		const next = (counts.get(key) ?? 0) + 1;
		counts.set(key, next);
		return next;
	},
	expire: async () => 1,
	ttl: async () => 60,
};

beforeEach(() => {
	counts.clear();
	unsubscribed.length = 0;
});

const SHARED_GMAIL_IP = "209.85.220.41";

async function statusOf(promise: Promise<unknown>): Promise<number> {
	try {
		await promise;
		return 200;
	} catch (error) {
		return (error as { status?: number }).status ?? 500;
	}
}

describe("one-click unsubscribe limits", () => {
	test("a burst of valid unsubscribes from one shared IP is never rejected", async () => {
		for (let i = 0; i < 200; i++) {
			const token = await signToken({
				contactId: `con_${i}`,
				organizationId: "org",
				expiresAt: 0,
			});
			const result = await oneClickUnsubscribeController({
				token,
				ip: SHARED_GMAIL_IP,
				store,
			});
			expect(result).toEqual({ success: true });
		}
		expect(unsubscribed.length).toBe(200);
	});

	test("replaying one token is bounded per contact but still answers success", async () => {
		const token = await signToken({
			contactId: "con_replay",
			organizationId: "org",
			expiresAt: 0,
		});
		for (let i = 0; i < CONTACT_MAX + 10; i++) {
			expect(
				await oneClickUnsubscribeController({ token, ip: "1.2.3.4", store }),
			).toEqual({ success: true });
		}
		expect(unsubscribed.length).toBe(CONTACT_MAX);
	});

	test("an expired but signed token still unsubscribes", async () => {
		setSystemTime(new Date("2020-01-01T00:00:00Z"));
		const token = await signToken({
			contactId: "con_old",
			organizationId: "org",
			expiresAt: 0,
		});
		setSystemTime();
		expect(await verifyToken(token)).toBeNull();
		await oneClickUnsubscribeController({ token, ip: "1.2.3.4", store });
		expect(unsubscribed).toEqual(["con_old"]);
	});

	test("forged tokens get 400 (not 401) and are limited per IP", async () => {
		const statuses: number[] = [];
		for (let i = 0; i <= INVALID_PER_IP_MAX; i++) {
			statuses.push(
				await statusOf(
					oneClickUnsubscribeController({
						token: "eyJjb250YWN0SWQiOiJ4In0.forged",
						ip: "6.6.6.6",
						store,
					}),
				),
			);
		}
		expect(statuses.slice(0, INVALID_PER_IP_MAX).every((s) => s === 400)).toBe(
			true,
		);
		expect(statuses.at(-1)).toBe(429);
		expect(unsubscribed).toEqual([]);
	});

	test("a counter left without expiry is re-armed instead of sticking", async () => {
		const token = await signToken({
			contactId: "con_stuck",
			organizationId: "org",
			expiresAt: 0,
		});
		counts.set("rate-limit:mgmt:one-click-contact:org:con_stuck", 10_000);
		const stuck = { ...store, ttl: async () => -1 };
		await oneClickUnsubscribeController({ token, ip: "1.2.3.4", store: stuck });
		expect(unsubscribed).toEqual(["con_stuck"]);
	});

	test("an export download token is not accepted as an unsubscribe token", async () => {
		const { token } = await signExportDownloadToken({
			exportId: "exp_1",
			organizationId: "org",
		});
		expect(await verifyToken(token, { allowExpired: true })).toBeNull();
	});
});

describe("unsubscribe never lifts a block", () => {
	// Loaded from the real module (the mock above only stands in for it in
	// the controller tests).
	test("a blocked contact stays blocked", async () => {
		const { unsubscribeMainList } = await import(
			`../src/routes/preferences/unsubscribe.helpers.ts?real=${Date.now()}`
		);
		const { db: fake, queries } = createFakeDb(() => []);
		const database = {
			query: {
				contact: {
					findFirst: async () => ({
						id: "con_1",
						status: "blocked",
						email: "a@b.co",
					}),
				},
			},
			update: (fake as unknown as { update: unknown }).update,
		};
		const result = await unsubscribeMainList(
			{ contactId: "con_1", organizationId: "org" },
			database,
		);
		expect(result).toEqual({ found: true, changed: false });
		expect(queries.filter((q: RecordedQuery) => q.op === "update")).toEqual([]);
	});
});
