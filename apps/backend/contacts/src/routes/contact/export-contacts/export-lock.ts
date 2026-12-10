import { redis } from "@be/contacts/utils/loader";

type LockStore = {
	setIfAbsent(
		key: string,
		value: unknown,
		ttlSeconds: number,
	): Promise<boolean>;
};

/**
 * Takes a single-flight export lock with SET NX EX. Returns false when
 * another export holds it. If Redis is down the export proceeds (fail open):
 * the route rate limit still bounds how many can start.
 */
export async function acquireExportLock(
	key: string,
	ttlSeconds: number,
	store: LockStore = redis,
): Promise<boolean> {
	try {
		return await store.setIfAbsent(key, Date.now(), ttlSeconds);
	} catch {
		return true;
	}
}
