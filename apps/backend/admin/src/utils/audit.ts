import { type DatabaseInstance, db } from "@reloop/db/client";
import { adminAuditLog } from "@reloop/db/schema";

/** A Drizzle transaction handle, as passed to `db.transaction(cb)`. */
export type AuditTx = Parameters<
	Parameters<DatabaseInstance["transaction"]>[0]
>[0];

/** Anything that can run the audit insert: the pool or an open transaction. */
export type AuditExecutor = DatabaseInstance | AuditTx;

export type AdminAuditEntry = {
	actorUserId: string;
	action: string;
	resourceType: string;
	resourceId?: string | null;
	organizationId?: string | null;
	metadata?: Record<string, unknown>;
};

/**
 * Record a platform-admin action.
 *
 * Pass the transaction that performs the change as `executor`, so the change
 * and its audit row commit together: an action that cannot be audited must
 * not happen. Only reads (and actions whose side effect lives outside
 * Postgres) should call this with the default pool, and they must call it
 * before the side effect so a failed insert aborts the action.
 */
export async function writeAdminAudit(
	{
		actorUserId,
		action,
		resourceType,
		resourceId,
		organizationId,
		metadata,
	}: AdminAuditEntry,
	executor: AuditExecutor = db,
): Promise<string> {
	const [row] = await executor
		.insert(adminAuditLog)
		.values({
			actorUserId,
			action,
			resourceType,
			resourceId: resourceId ?? null,
			organizationId: organizationId ?? null,
			metadata: metadata ?? null,
		})
		.returning({ id: adminAuditLog.id });
	if (!row) throw new Error("admin audit insert returned no row");
	return row.id;
}

/**
 * Run `run` and its audit insert in one transaction. `run` must do all its
 * writes through `tx` (shared `@reloop/db` helpers accept it as their client
 * and nest a savepoint). The audit row's fields can depend on the result via
 * `finalize`. If `run` throws or the audit insert fails, nothing commits.
 */
export async function withAdminAudit<T>(
	entry: AdminAuditEntry,
	run: (tx: AuditTx) => Promise<T>,
	finalize?: (result: T) => Partial<AdminAuditEntry>,
): Promise<T> {
	return db.transaction(async (tx) => {
		const result = await run(tx);
		await writeAdminAudit({ ...entry, ...finalize?.(result) }, tx);
		return result;
	});
}

/**
 * Shared `@reloop/db` helpers type their client as the pool. A transaction
 * exposes the same query API (and nests `.transaction()` as a savepoint), so
 * handing them the open transaction is safe; only the pool-only `$client`
 * property differs at the type level.
 */
export function txAsDb(tx: AuditTx): DatabaseInstance {
	return tx as unknown as DatabaseInstance;
}
