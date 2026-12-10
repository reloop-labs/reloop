/**
 * Yjs persistence against a real Redis (the Lua scripts are the thing under
 * test). Skipped when REDIS_URL / the local stack Redis is unreachable.
 */
import { afterAll, beforeAll, describe, expect, test } from "bun:test";
import {
	docKey,
	updatesKey,
	YjsPersistence,
	type YjsRedis,
} from "@be/template/utils/persistence";
import { createClient } from "redis";
import * as Y from "yjs";

const url = process.env.REDIS_URL || "redis://:reloop123@localhost:6379";
const client = createClient({
	url,
	socket: { connectTimeout: 1_000, reconnectStrategy: false },
});
client.on("error", () => {});
const redisUp = await client
	.connect()
	.then(() => true)
	.catch(() => false);

const raw = client as unknown as YjsRedis;
const used: string[] = [];

function room(): string {
	const name = `test-persist-${crypto.randomUUID()}`;
	used.push(name);
	return name;
}

function persistence(): YjsPersistence {
	return new YjsPersistence(async () => raw);
}

/** Let fire-and-forget update writes land. */
async function settle(p: YjsPersistence, name: string, expected: number) {
	for (let i = 0; i < 100; i++) {
		const stored = await raw.get(updatesKey(name));
		const doc = await raw.get(docKey(name));
		if ((stored ? JSON.parse(stored).length : 0) >= expected || doc) return;
		await Bun.sleep(10);
	}
	void p;
}

beforeAll(() => {
	if (!redisUp) console.warn("Redis unreachable; skipping persistence tests");
});

afterAll(async () => {
	if (!redisUp) return;
	for (const name of used) await raw.del([docKey(name), updatesKey(name)]);
	await client.quit();
});

describe.skipIf(!redisUp)("YjsPersistence", () => {
	test("binding the same room twice stores each edit once", async () => {
		const p = persistence();
		const name = room();
		const doc = new Y.Doc();
		let updateListeners = 0;
		const on = doc.on.bind(doc);
		doc.on = ((event: string, fn: (...args: never[]) => void) => {
			if (event === "update") updateListeners++;
			return on(event as "update", fn as never);
		}) as typeof doc.on;
		// Three clients join the same live room.
		await p.bindState(name, doc);
		await p.bindState(name, doc);
		await p.bindState(name, doc);
		expect(updateListeners).toBe(1);

		doc.getText("t").insert(0, "hello");
		await settle(p, name, 1);
		await Bun.sleep(50);

		const stored = JSON.parse((await raw.get(updatesKey(name))) ?? "[]");
		expect(stored).toHaveLength(1);
	});

	test("concurrent appends are not lost", async () => {
		const p = persistence();
		const name = room();
		const source = new Y.Doc();
		const updates: Uint8Array[] = [];
		source.on("update", (u: Uint8Array) => updates.push(u));
		for (let i = 0; i < 50; i++) source.getText("t").insert(i, "x");

		await Promise.all(updates.map((u) => p.storeUpdate(name, u)));

		const stored = JSON.parse((await raw.get(updatesKey(name))) ?? "[]");
		expect(stored).toHaveLength(50);
		const restored = new Y.Doc();
		for (const u of stored) {
			Y.applyUpdate(restored, new Uint8Array(Buffer.from(u, "base64")));
		}
		expect(restored.getText("t").toString()).toBe("x".repeat(50));
	});

	test("keeps the stored format byte-identical to JSON.stringify", async () => {
		const p = persistence();
		const name = room();
		const a = Buffer.from([1, 2, 3]).toString("base64");
		const b = Buffer.from([4, 5, 6]).toString("base64");
		// What the previous implementation wrote.
		await client.set(updatesKey(name), JSON.stringify([a, b]));

		await p.storeUpdate(name, new Uint8Array([7, 8, 9]));
		const c = Buffer.from([7, 8, 9]).toString("base64");
		expect(await raw.get(updatesKey(name))).toBe(JSON.stringify([a, b, c]));
		expect(await client.ttl(updatesKey(name))).toBeGreaterThan(0);

		const fresh = room();
		await p.storeUpdate(fresh, new Uint8Array([7, 8, 9]));
		expect(await raw.get(updatesKey(fresh))).toBe(JSON.stringify([c]));
	});

	test("loads documents persisted by the previous implementation", async () => {
		const p = persistence();
		const name = room();
		const old = new Y.Doc();
		old.getText("t").insert(0, "snapshot");
		const snap = Buffer.from(Y.encodeStateAsUpdate(old)).toString("base64");
		const tail = new Y.Doc();
		Y.applyUpdate(tail, Y.encodeStateAsUpdate(old));
		let delta: Uint8Array | null = null;
		tail.on("update", (u: Uint8Array) => {
			delta = u;
		});
		tail.getText("t").insert(8, "+edit");
		await client.set(docKey(name), snap);
		await client.set(
			updatesKey(name),
			JSON.stringify([
				Buffer.from(delta as unknown as Uint8Array).toString("base64"),
			]),
		);

		const doc = new Y.Doc();
		await p.bindState(name, doc);
		expect(doc.getText("t").toString()).toBe("snapshot+edit");
		// Loading must not write the stored state back as new updates.
		await Bun.sleep(50);
		expect(JSON.parse((await raw.get(updatesKey(name))) ?? "[]")).toHaveLength(
			1,
		);
	});

	test("compaction under concurrent writes keeps every edit", async () => {
		const p = persistence();
		const name = room();
		const source = new Y.Doc();
		const updates: Uint8Array[] = [];
		source.on("update", (u: Uint8Array) => updates.push(u));
		// Crosses the 100-update compaction threshold more than twice.
		for (let i = 0; i < 250; i++) source.getText("t").insert(i, "y");

		await Promise.all(updates.map((u) => p.storeUpdate(name, u)));

		const doc = await p.getDoc(name);
		expect(doc?.getText("t").toString()).toBe("y".repeat(250));
		const remaining = JSON.parse((await raw.get(updatesKey(name))) ?? "[]");
		expect(remaining.length).toBeLessThan(250);
	});

	test("existingDocs looks up ids without scanning", async () => {
		const p = persistence();
		const name = room();
		await client.set(docKey(name), "AA==");
		expect(await p.existingDocs([name, room()])).toEqual([name]);
	});
});
