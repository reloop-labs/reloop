import { isIP } from "node:net";
import { and, desc, eq, ilike, inArray, isNull, or, sql } from "drizzle-orm";
import { type DatabaseInstance, db } from "./client";
import {
	assertCanAssignDedicatedIp,
	DEFAULT_WARMUP_SCHEDULE,
	type EgressDecision,
	emptyProviderCounts,
	normalizeProviderCounts,
	pickDedicatedEgress,
	type WarmupSnapshot,
	warmupProgressView,
} from "./ip-warmup";
import { organization } from "./schema/auth";
import { organizationPlan } from "./schema/billing";
import {
	type IpWarmupOverflow,
	ipWarmup,
	type MailboxProvider,
	organizationSendingIp,
	type SendingIpKind,
	type SendingIpStatus,
	sendingIp,
	type WarmupPhase,
} from "./schema/sending-ip";
import { isSelfHosted } from "./self-hosted";

export function parseSendingIpAddress(
	raw: string,
): { address: string; family: 4 | 6 } | null {
	const address = raw.trim();
	const family = isIP(address);
	if (family !== 4 && family !== 6) return null;
	return {
		address: family === 6 ? address.toLowerCase() : address,
		family,
	};
}

export function parseSendingHostname(raw: string): string | null {
	const hostname = raw.trim().toLowerCase();
	if (hostname.length < 1 || hostname.length > 255) return null;
	if (hostname.includes(" ")) return null;
	if (!/^[a-z0-9]([a-z0-9.-]*[a-z0-9])?$/i.test(hostname)) return null;
	return hostname;
}

function snapshotFromRow(row: typeof ipWarmup.$inferSelect): WarmupSnapshot {
	return {
		status: row.status,
		overflow: row.overflow,
		schedule: row.schedule,
		startedAt: row.startedAt,
		completedAt: row.completedAt,
		pausedAt: row.pausedAt,
		sentTodayByProvider: normalizeProviderCounts(row.sentTodayByProvider),
		dailyWindowStart: row.dailyWindowStart,
		daysSent: row.daysSent,
	};
}

export type SendingIpFilters = {
	limit?: number;
	offset?: number;
	q?: string;
	kind?: SendingIpKind;
	status?: SendingIpStatus;
	assigned?: boolean;
};

export async function listSendingIps(
	filters: SendingIpFilters = {},
	client: DatabaseInstance = db,
) {
	const limit = filters.limit ?? 50;
	const offset = filters.offset ?? 0;
	const conditions = [];
	if (filters.kind) conditions.push(eq(sendingIp.kind, filters.kind));
	if (filters.status) conditions.push(eq(sendingIp.status, filters.status));
	if (filters.q) {
		const search = or(
			ilike(sendingIp.address, `%${filters.q}%`),
			ilike(sendingIp.hostname, `%${filters.q}%`),
		);
		if (search) conditions.push(search);
	}

	const whereClause = conditions.length > 0 ? and(...conditions) : undefined;

	const rows = await client
		.select({
			ip: sendingIp,
			assignment: organizationSendingIp,
			organizationName: organization.name,
			warmup: ipWarmup,
		})
		.from(sendingIp)
		.leftJoin(
			organizationSendingIp,
			and(
				eq(organizationSendingIp.sendingIpId, sendingIp.id),
				isNull(organizationSendingIp.unassignedAt),
			),
		)
		.leftJoin(
			organization,
			eq(organization.id, organizationSendingIp.organizationId),
		)
		.leftJoin(
			ipWarmup,
			eq(ipWarmup.organizationSendingIpId, organizationSendingIp.id),
		)
		.where(whereClause)
		.orderBy(desc(sendingIp.createdAt));

	const filtered =
		filters.assigned == null
			? rows
			: rows.filter((row) =>
					filters.assigned ? Boolean(row.assignment?.id) : !row.assignment?.id,
				);

	const total = filtered.length;
	const items = filtered.slice(offset, offset + limit);
	return { items, total };
}

export async function getSendingIp(
	sendingIpId: string,
	client: DatabaseInstance = db,
) {
	const [row] = await client
		.select({
			ip: sendingIp,
			assignment: organizationSendingIp,
			organizationName: organization.name,
			warmup: ipWarmup,
		})
		.from(sendingIp)
		.leftJoin(
			organizationSendingIp,
			and(
				eq(organizationSendingIp.sendingIpId, sendingIp.id),
				isNull(organizationSendingIp.unassignedAt),
			),
		)
		.leftJoin(
			organization,
			eq(organization.id, organizationSendingIp.organizationId),
		)
		.leftJoin(
			ipWarmup,
			eq(ipWarmup.organizationSendingIpId, organizationSendingIp.id),
		)
		.where(eq(sendingIp.id, sendingIpId))
		.limit(1);
	return row ?? null;
}

export type CreateSendingIpInput = {
	address: string;
	hostname: string;
	kind: SendingIpKind;
	notes?: string | null;
};

export type CreateSendingIpResult =
	| { ok: true; ip: typeof sendingIp.$inferSelect }
	| {
			ok: false;
			code: "invalid_address" | "invalid_hostname" | "duplicate_address";
	  };

export async function createSendingIp(
	input: CreateSendingIpInput,
	client: DatabaseInstance = db,
): Promise<CreateSendingIpResult> {
	const parsed = parseSendingIpAddress(input.address);
	if (!parsed) return { ok: false, code: "invalid_address" };
	const hostname = parseSendingHostname(input.hostname);
	if (!hostname) return { ok: false, code: "invalid_hostname" };

	const existing = await client.query.sendingIp.findFirst({
		where: eq(sendingIp.address, parsed.address),
	});
	if (existing) return { ok: false, code: "duplicate_address" };

	const [ip] = await client
		.insert(sendingIp)
		.values({
			address: parsed.address,
			hostname,
			kind: input.kind,
			notes: input.notes ?? null,
		})
		.returning();
	if (!ip) return { ok: false, code: "duplicate_address" };
	return { ok: true, ip };
}

export type UpdateSendingIpInput = {
	hostname?: string;
	kind?: SendingIpKind;
	status?: SendingIpStatus;
	notes?: string | null;
};

export type UpdateSendingIpResult =
	| { ok: true; ip: typeof sendingIp.$inferSelect }
	| {
			ok: false;
			code: "not_found" | "invalid_hostname" | "assigned" | "invalid_status";
	  };

export async function updateSendingIp(
	sendingIpId: string,
	input: UpdateSendingIpInput,
	client: DatabaseInstance = db,
): Promise<UpdateSendingIpResult> {
	const ip = await client.query.sendingIp.findFirst({
		where: eq(sendingIp.id, sendingIpId),
	});
	if (!ip) return { ok: false, code: "not_found" };

	let hostname = ip.hostname;
	if (input.hostname != null) {
		const parsed = parseSendingHostname(input.hostname);
		if (!parsed) return { ok: false, code: "invalid_hostname" };
		hostname = parsed;
	}

	const kindChanged = input.kind != null && input.kind !== ip.kind;
	if (
		kindChanged ||
		input.status === "retired" ||
		input.status === "disabled"
	) {
		const assigned = await client.query.organizationSendingIp.findFirst({
			where: and(
				eq(organizationSendingIp.sendingIpId, sendingIpId),
				isNull(organizationSendingIp.unassignedAt),
			),
		});
		if (assigned) return { ok: false, code: "assigned" };
	}

	const [updated] = await client
		.update(sendingIp)
		.set({
			hostname,
			kind: input.kind ?? ip.kind,
			status: input.status ?? ip.status,
			notes: input.notes === undefined ? ip.notes : input.notes,
			updatedAt: new Date(),
		})
		.where(eq(sendingIp.id, sendingIpId))
		.returning();
	if (!updated) return { ok: false, code: "not_found" };
	return { ok: true, ip: updated };
}

type Transaction = Parameters<
	Parameters<DatabaseInstance["transaction"]>[0]
>[0];

/**
 * Lock an organization's active assignments, always in id order and before
 * any sending_ip or ip_warmup row. Sending, assigning and unassigning all
 * go through here, so they queue up instead of deadlocking, and concurrent sends
 * cannot both claim the same warmup budget.
 */
function lockActiveAssignments(
	tx: Transaction,
	organizationId: string,
): Promise<(typeof organizationSendingIp.$inferSelect)[]> {
	return tx
		.select()
		.from(organizationSendingIp)
		.where(
			and(
				eq(organizationSendingIp.organizationId, organizationId),
				isNull(organizationSendingIp.unassignedAt),
			),
		)
		.orderBy(organizationSendingIp.id)
		.for("update")
		.execute();
}

/**
 * Lock an organization while its IPs are added or removed, so the assignments
 * read next cannot miss one that is being added. Taken before
 * `lockActiveAssignments`; sends don't need it.
 */
function lockOrganization(
	tx: Transaction,
	organizationId: string,
): Promise<{ id: string }[]> {
	return tx
		.select({ id: organization.id })
		.from(organization)
		.where(eq(organization.id, organizationId))
		.for("no key update")
		.execute();
}

export type AssignDedicatedIpInput = {
	sendingIpId: string;
	organizationId: string;
	assignedByUserId?: string | null;
	isPrimary?: boolean;
	overflow?: IpWarmupOverflow;
	startWarmup?: boolean;
	now?: Date;
	schedule?: WarmupPhase[];
};

export type AssignDedicatedIpResult =
	| {
			ok: true;
			assignment: typeof organizationSendingIp.$inferSelect;
			warmup: typeof ipWarmup.$inferSelect;
			ip: typeof sendingIp.$inferSelect;
	  }
	| {
			ok: false;
			code:
				| "ip_not_found"
				| "not_dedicated"
				| "not_active"
				| "already_assigned"
				| "org_not_found"
				| "entitlement";
	  };

export async function assignDedicatedIp(
	input: AssignDedicatedIpInput,
	outer: DatabaseInstance = db,
): Promise<AssignDedicatedIpResult> {
	const now = input.now ?? new Date();
	return outer.transaction(async (tx) => {
		const [org] = await lockOrganization(tx, input.organizationId);
		const orgAssignments = await lockActiveAssignments(
			tx,
			input.organizationId,
		);

		const [lockedIp] = await tx
			.select()
			.from(sendingIp)
			.where(eq(sendingIp.id, input.sendingIpId))
			.for("update");

		const [activeAssignment] = await tx
			.select()
			.from(organizationSendingIp)
			.where(
				and(
					eq(organizationSendingIp.sendingIpId, input.sendingIpId),
					isNull(organizationSendingIp.unassignedAt),
				),
			)
			.limit(1);

		const plan = await tx.query.organizationPlan.findFirst({
			where: eq(organizationPlan.organizationId, input.organizationId),
		});

		const check = assertCanAssignDedicatedIp({
			ip: lockedIp ? { kind: lockedIp.kind, status: lockedIp.status } : null,
			alreadyAssigned: activeAssignment != null,
			orgExists: org != null,
			dedicatedIpCount: !isSelfHosted()
				? (plan?.dedicatedIpCount ?? 0)
				: Number.POSITIVE_INFINITY,
			currentOrgIpCount: orgAssignments.length,
		});
		if (!check.ok) return check;
		if (!lockedIp) return { ok: false, code: "ip_not_found" as const };

		const makePrimary = input.isPrimary === true || orgAssignments.length === 0;
		if (makePrimary) {
			await tx
				.update(organizationSendingIp)
				.set({ isPrimary: false, updatedAt: now })
				.where(
					and(
						eq(organizationSendingIp.organizationId, input.organizationId),
						isNull(organizationSendingIp.unassignedAt),
						eq(organizationSendingIp.isPrimary, true),
					),
				);
		}

		const startWarmup = input.startWarmup !== false;
		const [assignment] = await tx
			.insert(organizationSendingIp)
			.values({
				organizationId: input.organizationId,
				sendingIpId: lockedIp.id,
				assignedByUserId: input.assignedByUserId ?? null,
				isPrimary: makePrimary,
				assignedAt: now,
				updatedAt: now,
			})
			.returning();
		if (!assignment) return { ok: false, code: "already_assigned" as const };

		const [warmup] = await tx
			.insert(ipWarmup)
			.values({
				organizationSendingIpId: assignment.id,
				sendingIpId: lockedIp.id,
				organizationId: input.organizationId,
				status: startWarmup ? "active" : "pending",
				overflow: input.overflow ?? "shared",
				schedule: input.schedule ?? DEFAULT_WARMUP_SCHEDULE,
				startedAt: startWarmup ? now : null,
				sentTodayByProvider: emptyProviderCounts(),
				dailyWindowStart: now,
				createdAt: now,
				updatedAt: now,
			})
			.returning();
		if (!warmup) return { ok: false, code: "already_assigned" as const };

		return { ok: true, assignment, warmup, ip: lockedIp };
	});
}

export type UnassignDedicatedIpResult =
	| { ok: true; ip: typeof sendingIp.$inferSelect }
	| { ok: false; code: "ip_not_found" | "not_assigned" };

export async function unassignDedicatedIp(
	sendingIpId: string,
	outer: DatabaseInstance = db,
	now: Date = new Date(),
): Promise<UnassignDedicatedIpResult> {
	return outer.transaction(async (tx) => {
		const ip = await tx.query.sendingIp.findFirst({
			where: eq(sendingIp.id, sendingIpId),
		});
		if (!ip) return { ok: false, code: "ip_not_found" as const };

		const [current] = await tx
			.select({ organizationId: organizationSendingIp.organizationId })
			.from(organizationSendingIp)
			.where(
				and(
					eq(organizationSendingIp.sendingIpId, sendingIpId),
					isNull(organizationSendingIp.unassignedAt),
				),
			);
		if (current) await lockOrganization(tx, current.organizationId);
		const orgAssignments = current
			? await lockActiveAssignments(tx, current.organizationId)
			: [];
		const assignment = orgAssignments.find(
			(row) => row.sendingIpId === sendingIpId,
		);
		if (!assignment) return { ok: false, code: "not_assigned" as const };

		await tx
			.update(organizationSendingIp)
			.set({
				unassignedAt: now,
				isPrimary: false,
				updatedAt: now,
			})
			.where(eq(organizationSendingIp.id, assignment.id));

		await tx
			.update(ipWarmup)
			.set({
				status: "aborted",
				updatedAt: now,
			})
			.where(
				and(
					eq(ipWarmup.organizationSendingIpId, assignment.id),
					sql`${ipWarmup.status} in ('pending', 'active', 'paused')`,
				),
			);

		if (assignment.isPrimary) {
			const [nextPrimary] = orgAssignments
				.filter((row) => row.id !== assignment.id)
				.sort((a, b) => a.assignedAt.getTime() - b.assignedAt.getTime());
			if (nextPrimary) {
				await tx
					.update(organizationSendingIp)
					.set({ isPrimary: true, updatedAt: now })
					.where(eq(organizationSendingIp.id, nextPrimary.id));
			}
		}

		return { ok: true, ip };
	});
}

export type WarmupAction = "pause" | "resume" | "complete" | "restart";

export type SetWarmupActionResult =
	| { ok: true; warmup: typeof ipWarmup.$inferSelect }
	| {
			ok: false;
			code: "ip_not_found" | "not_assigned" | "invalid_action";
	  };

export async function setWarmupAction(
	sendingIpId: string,
	action: WarmupAction,
	outer: DatabaseInstance = db,
	now: Date = new Date(),
): Promise<SetWarmupActionResult> {
	return outer.transaction(async (tx) => {
		const [assignment] = await tx
			.select()
			.from(organizationSendingIp)
			.where(
				and(
					eq(organizationSendingIp.sendingIpId, sendingIpId),
					isNull(organizationSendingIp.unassignedAt),
				),
			)
			.limit(1);
		if (!assignment) {
			const ip = await tx.query.sendingIp.findFirst({
				where: eq(sendingIp.id, sendingIpId),
			});
			return {
				ok: false,
				code: ip ? "not_assigned" : "ip_not_found",
			};
		}

		const [warmup] = await tx
			.select()
			.from(ipWarmup)
			.where(eq(ipWarmup.organizationSendingIpId, assignment.id))
			.for("update");
		if (!warmup) return { ok: false, code: "not_assigned" as const };

		let patch: Partial<typeof ipWarmup.$inferInsert> = { updatedAt: now };
		if (action === "pause") {
			if (warmup.status !== "active" && warmup.status !== "pending") {
				return { ok: false, code: "invalid_action" as const };
			}
			patch = { ...patch, status: "paused", pausedAt: now };
		} else if (action === "resume") {
			if (warmup.status !== "paused" && warmup.status !== "pending") {
				return { ok: false, code: "invalid_action" as const };
			}
			patch = {
				...patch,
				status: "active",
				pausedAt: null,
				startedAt: warmup.startedAt ?? now,
			};
		} else if (action === "complete") {
			if (warmup.status === "aborted") {
				return { ok: false, code: "invalid_action" as const };
			}
			patch = {
				...patch,
				status: "completed",
				completedAt: now,
				startedAt: warmup.startedAt ?? now,
			};
		} else if (action === "restart") {
			patch = {
				...patch,
				status: "active",
				startedAt: now,
				completedAt: null,
				pausedAt: null,
				sentTodayByProvider: emptyProviderCounts(),
				dailyWindowStart: now,
				daysSent: 0,
			};
		}

		const [updated] = await tx
			.update(ipWarmup)
			.set(patch)
			.where(eq(ipWarmup.id, warmup.id))
			.returning();
		if (!updated) return { ok: false, code: "not_assigned" as const };
		return { ok: true, warmup: updated };
	});
}

export async function listOrganizationSendingIps(
	organizationId: string,
	client: DatabaseInstance = db,
) {
	const plan = await client.query.organizationPlan.findFirst({
		where: eq(organizationPlan.organizationId, organizationId),
	});

	const items = await client
		.select({
			ip: sendingIp,
			assignment: organizationSendingIp,
			organizationName: organization.name,
			warmup: ipWarmup,
		})
		.from(organizationSendingIp)
		.innerJoin(sendingIp, eq(sendingIp.id, organizationSendingIp.sendingIpId))
		.innerJoin(
			organization,
			eq(organization.id, organizationSendingIp.organizationId),
		)
		.leftJoin(
			ipWarmup,
			eq(ipWarmup.organizationSendingIpId, organizationSendingIp.id),
		)
		.where(
			and(
				eq(organizationSendingIp.organizationId, organizationId),
				isNull(organizationSendingIp.unassignedAt),
			),
		)
		.orderBy(
			desc(organizationSendingIp.isPrimary),
			organizationSendingIp.assignedAt,
		);

	return {
		organizationId,
		dedicatedIpCount: plan?.dedicatedIpCount ?? 0,
		assignedCount: items.length,
		items,
	};
}

export function presentOrganizationSendingIps(
	result: Awaited<ReturnType<typeof listOrganizationSendingIps>>,
	now: Date = new Date(),
) {
	return {
		dedicatedIpCount: result.dedicatedIpCount,
		assignedCount: result.assignedCount,
		items: result.items.map((row) => ({
			id: row.ip.id,
			address: row.ip.address,
			hostname: row.ip.hostname,
			isPrimary: row.assignment.isPrimary,
			assignedAt: row.assignment.assignedAt,
			warmup: row.warmup ? warmupProgressView(row.warmup, now) : null,
		})),
	};
}

export type OrgEgress = {
	pool: "dedicated" | "shared" | "defer";
	provider: MailboxProvider;
	reason: EgressDecision["reason"];
	sendingIpId: string | null;
	address: string | null;
	hostname: string | null;
	day: number;
	dailyCap: number | null;
	sentToday: number;
};

/**
 * Pick the dedicated IP for one accepted message and reserve its warmup
 * budget. See `pickDedicatedEgress` for how an IP is chosen.
 */
export async function resolveOrgEgress(
	organizationId: string,
	args: {
		provider: MailboxProvider;
		recipientCount?: number;
		/** Addresses the mail server can send from; undefined if unknown. */
		bindableIps?: string[];
		now?: Date;
	},
	outer: DatabaseInstance = db,
): Promise<OrgEgress> {
	const now = args.now ?? new Date();
	return outer.transaction(async (tx) => {
		const assignments = await lockActiveAssignments(tx, organizationId);

		const ips =
			assignments.length > 0
				? await tx
						.select()
						.from(sendingIp)
						.where(
							inArray(
								sendingIp.id,
								assignments.map((row) => row.sendingIpId),
							),
						)
						.orderBy(sendingIp.id)
						.for("update")
				: [];

		const warmups =
			assignments.length > 0
				? await tx
						.select()
						.from(ipWarmup)
						.where(
							inArray(
								ipWarmup.organizationSendingIpId,
								assignments.map((row) => row.id),
							),
						)
						.orderBy(ipWarmup.id)
						.for("update")
				: [];

		const rows = assignments
			.flatMap((assignment) => {
				const ip = ips.find((row) => row.id === assignment.sendingIpId);
				if (!ip) return [];
				const warmup =
					warmups.find(
						(row) => row.organizationSendingIpId === assignment.id,
					) ?? null;
				return [{ assignment, ip, warmup }];
			})
			.sort(
				(a, b) =>
					Number(b.assignment.isPrimary) - Number(a.assignment.isPrimary) ||
					a.assignment.assignedAt.getTime() - b.assignment.assignedAt.getTime(),
			);

		const { index, decision } = pickDedicatedEgress({
			candidates: rows.map(({ ip, warmup }) => ({
				address: ip.address,
				ipStatus: ip.status,
				warmup: warmup ? snapshotFromRow(warmup) : null,
			})),
			provider: args.provider,
			recipientCount: args.recipientCount ?? 1,
			bindableIps: args.bindableIps,
			now,
		});
		const chosen = index === null ? undefined : rows[index];

		if (chosen?.warmup && decision.warmupNext) {
			await tx
				.update(ipWarmup)
				.set({
					status: decision.warmupNext.status,
					sentTodayByProvider: decision.warmupNext.sentTodayByProvider,
					dailyWindowStart: decision.warmupNext.dailyWindowStart,
					daysSent: decision.warmupNext.daysSent,
					completedAt: decision.warmupNext.completedAt,
					updatedAt: now,
				})
				.where(eq(ipWarmup.id, chosen.warmup.id));
		}

		return {
			pool: decision.pool,
			provider: decision.provider,
			reason: decision.reason,
			sendingIpId: chosen?.ip.id ?? null,
			address: chosen?.ip.address ?? null,
			hostname: chosen?.ip.hostname ?? null,
			day: decision.day,
			dailyCap: decision.dailyCap,
			sentToday: decision.sentToday,
		};
	});
}

export type SharedSendingIp = { address: string; hostname: string };

/** Active IPs that mail without a dedicated IP is spread across. */
export async function listSharedSendingIps(
	client: DatabaseInstance = db,
): Promise<SharedSendingIp[]> {
	return client
		.select({ address: sendingIp.address, hostname: sendingIp.hostname })
		.from(sendingIp)
		.where(and(eq(sendingIp.kind, "shared"), eq(sendingIp.status, "active")))
		.orderBy(sendingIp.address);
}
