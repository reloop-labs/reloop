import { templateConfig } from "@be/template/template.config";
import { Elysia } from "elysia";
import { log } from "evlog";
import { createClient } from "redis";
import * as Y from "yjs";

const MAX_UPDATES_BEFORE_COMPACT = 100;
const DOC_TTL_SECONDS = 60 * 60 * 24 * 90;
const UPDATES_TTL_SECONDS = 60 * 60 * 24 * 30;
const COMPACT_ATTEMPTS = 5;

/*
 * Storage format (must stay byte-identical; documents persisted by earlier
 * versions, and by the future Rust port, read the same keys):
 *   yjsdoc:<templateId>  raw base64 of a Yjs v1 state update, TTL 90 d
 *   yjsupd:<templateId>  JSON array of base64 v1 updates, e.g. ["AQ..","AQ.."],
 *                        TTL 30 d, folded into yjsdoc every 100 entries
 *
 * Base64 never contains `"`, `,`, `[` or `]`, so the array can be appended to
 * and trimmed as a string inside Redis, atomically, without parsing JSON.
 */
export const docKey = (name: string): string => `yjsdoc:${name}`;
export const updatesKey = (name: string): string => `yjsupd:${name}`;

/**
 * Append one update to the JSON array in a single atomic step and return the
 * new length. Replaces a GET-push-SET round trip that lost updates when two
 * writers interleaved.
 */
const APPEND_UPDATE_LUA = `
local cur = redis.call('GET', KEYS[1])
local item = '"' .. ARGV[1] .. '"'
local nextv
if (not cur) or cur == '[]' or string.sub(cur, -1) ~= ']' then
  nextv = '[' .. item .. ']'
else
  nextv = string.sub(cur, 1, -2) .. ',' .. item .. ']'
end
redis.call('SET', KEYS[1], nextv, 'EX', tonumber(ARGV[2]))
local _, commas = string.gsub(nextv, ',', '')
return commas + 1
`;

/**
 * Compare-and-swap compaction. Writes the merged snapshot and drops exactly
 * the updates it was built from, but only if neither key changed in a way
 * the caller didn't see:
 *   - the snapshot must still be the one the caller read (ARGV[1]);
 *   - the update list must still start with what the caller read (ARGV[2]);
 *     updates appended since then are kept.
 * Returns 1 on success, 0 when the caller must re-read and retry.
 */
const COMPACT_LUA = `
local doc = redis.call('GET', KEYS[1]) or ''
if doc ~= ARGV[1] then return 0 end
local cur = redis.call('GET', KEYS[2]) or ''
local seen = ARGV[2]
local rest = ''
if seen ~= '' and seen ~= '[]' then
  local prefix = string.sub(seen, 1, -2)
  if string.sub(cur, 1, #prefix) ~= prefix then return 0 end
  local tail = string.sub(cur, #prefix + 1)
  if tail ~= ']' then rest = '[' .. string.sub(tail, 2) end
else
  if cur ~= '' and cur ~= '[]' then rest = cur end
end
redis.call('SET', KEYS[1], ARGV[3], 'EX', tonumber(ARGV[4]))
if rest == '' then
  redis.call('DEL', KEYS[2])
else
  redis.call('SET', KEYS[2], rest, 'EX', tonumber(ARGV[5]))
end
return 1
`;

/** The few raw Redis operations persistence needs. */
export type YjsRedis = {
	get(key: string): Promise<string | null>;
	del(keys: string[]): Promise<unknown>;
	exists(key: string): Promise<number>;
	eval(
		script: string,
		options: { keys: string[]; arguments: string[] },
	): Promise<unknown>;
	ping(): Promise<unknown>;
};

function createRedis(url: string): () => Promise<YjsRedis> {
	let client: ReturnType<typeof createClient> | null = null;
	let connecting: Promise<YjsRedis> | null = null;
	return () => {
		if (client?.isOpen) return Promise.resolve(client as unknown as YjsRedis);
		if (!connecting) {
			const next = createClient({ url, socket: { connectTimeout: 15_000 } });
			next.on("error", (err) => {
				log.error({ message: "Yjs persistence Redis error", error: err });
			});
			connecting = next
				.connect()
				.then(() => {
					client = next;
					return next as unknown as YjsRedis;
				})
				.finally(() => {
					connecting = null;
				});
		}
		return connecting;
	};
}

function encode(data: Uint8Array): string {
	return Buffer.from(data).toString("base64");
}

function decode(data: string): Uint8Array {
	return new Uint8Array(Buffer.from(data, "base64"));
}

function parseUpdates(raw: string | null): string[] {
	if (!raw) return [];
	try {
		const parsed: unknown = JSON.parse(raw);
		return Array.isArray(parsed)
			? parsed.filter((u): u is string => typeof u === "string")
			: [];
	} catch {
		return [];
	}
}

export class YjsPersistence {
	private readonly redis: () => Promise<YjsRedis>;
	/**
	 * One bind per live Y.Doc. Rooms call bindState on every client join;
	 * without this each join stacked another update listener, so every edit
	 * was stored once per client that had ever joined.
	 */
	private readonly bound = new WeakMap<Y.Doc, Promise<void>>();

	constructor(redis?: () => Promise<YjsRedis>) {
		this.redis = redis ?? createRedis(templateConfig.REDIS_URL);
	}

	bindState(name: string, doc: Y.Doc): Promise<void> {
		let binding = this.bound.get(doc);
		if (!binding) {
			binding = this.load(name, doc).catch((err) => {
				// Let a later join retry the load.
				this.bound.delete(doc);
				throw err;
			});
			this.bound.set(doc, binding);
		}
		return binding;
	}

	private async load(name: string, doc: Y.Doc): Promise<void> {
		const redis = await this.redis();
		const [snapshot, rawUpdates] = await Promise.all([
			redis.get(docKey(name)),
			redis.get(updatesKey(name)),
		]);
		// Apply what's stored with a marker origin so the listener below
		// doesn't write it straight back.
		Y.transact(
			doc,
			() => {
				if (snapshot) Y.applyUpdate(doc, decode(snapshot));
				for (const u of parseUpdates(rawUpdates)) Y.applyUpdate(doc, decode(u));
			},
			this,
		);
		doc.on("update", (update: Uint8Array, origin: unknown) => {
			if (origin === this) return;
			this.storeUpdate(name, update).catch((err) => {
				log.error({
					message: "[collab] failed to persist Yjs update",
					roomName: name,
					error: err,
				});
			});
		});
		if (parseUpdates(rawUpdates).length >= MAX_UPDATES_BEFORE_COMPACT) {
			await this.compact(name, doc);
		}
	}

	async storeUpdate(name: string, update: Uint8Array): Promise<void> {
		const redis = await this.redis();
		const length = Number(
			await redis.eval(APPEND_UPDATE_LUA, {
				keys: [updatesKey(name)],
				arguments: [encode(update), String(UPDATES_TTL_SECONDS)],
			}),
		);
		if (length >= MAX_UPDATES_BEFORE_COMPACT) {
			await this.compact(name, null);
		}
	}

	async writeState(name: string, doc: Y.Doc): Promise<void> {
		await this.compact(name, doc);
	}

	/**
	 * Fold the update list into the snapshot. With `doc` (a live room, which
	 * already holds every stored update) its state is written; without it the
	 * state is rebuilt from Redis. Either way the write is a CAS, retried if
	 * another writer got there first.
	 */
	private async compact(name: string, doc: Y.Doc | null): Promise<void> {
		const redis = await this.redis();
		for (let attempt = 0; attempt < COMPACT_ATTEMPTS; attempt++) {
			const [snapshot, rawUpdates] = await Promise.all([
				redis.get(docKey(name)),
				redis.get(updatesKey(name)),
			]);
			let merged: Uint8Array;
			if (doc) {
				merged = Y.encodeStateAsUpdate(doc);
			} else {
				const rebuilt = new Y.Doc();
				try {
					if (snapshot) Y.applyUpdate(rebuilt, decode(snapshot));
					for (const u of parseUpdates(rawUpdates)) {
						Y.applyUpdate(rebuilt, decode(u));
					}
					merged = Y.encodeStateAsUpdate(rebuilt);
				} finally {
					rebuilt.destroy();
				}
			}
			const ok = await redis.eval(COMPACT_LUA, {
				keys: [docKey(name), updatesKey(name)],
				arguments: [
					snapshot ?? "",
					rawUpdates ?? "",
					encode(merged),
					String(DOC_TTL_SECONDS),
					String(UPDATES_TTL_SECONDS),
				],
			});
			if (Number(ok) === 1) return;
		}
		// Contended: leave the update list as is. Nothing is lost; the next
		// append past the threshold tries again.
		log.warn({ message: "[collab] Yjs compaction contended", roomName: name });
	}

	async getDoc(name: string): Promise<Y.Doc | null> {
		const redis = await this.redis();
		const [snapshot, rawUpdates] = await Promise.all([
			redis.get(docKey(name)),
			redis.get(updatesKey(name)),
		]);
		if (!snapshot) return null;

		const doc = new Y.Doc();
		Y.applyUpdate(doc, decode(snapshot));
		for (const u of parseUpdates(rawUpdates)) Y.applyUpdate(doc, decode(u));
		return doc;
	}

	/**
	 * Which of these template ids have a stored document. Replaces a
	 * `KEYS yjsdoc:*` scan, which blocked Redis for every service.
	 */
	async existingDocs(names: string[]): Promise<string[]> {
		const redis = await this.redis();
		const found = await Promise.all(
			names.map(async (name) =>
				(await redis.exists(docKey(name))) ? name : null,
			),
		);
		return found.filter((name): name is string => name !== null);
	}

	async deleteDoc(name: string): Promise<void> {
		const redis = await this.redis();
		await redis.del([docKey(name), updatesKey(name)]);
	}

	async checkHealth(): Promise<void> {
		const redis = await this.redis();
		await redis.ping();
	}
}

export const persistencePlugin = new Elysia({ name: "persistence" })
	.state("persistence", null as YjsPersistence | null)
	.onStart(async ({ store }) => {
		try {
			if (store.persistence) return;
			const persistence = new YjsPersistence();
			await persistence.checkHealth();
			store.persistence = persistence;
			log.info("server", "📦 Yjs persistence ready");
		} catch (err) {
			log.warn({
				...{ error: err },
				message: "⚠️  Redis unavailable — running without persistence",
			});
			store.persistence = null;
		}
	})
	.derive(({ store }) => ({ persistence: store.persistence }));
