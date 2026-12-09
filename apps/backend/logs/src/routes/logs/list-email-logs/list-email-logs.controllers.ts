import { db } from "@reloop/db/client";
import {
	afterCursor,
	cursorOrderBy,
	decodeCursor,
	toCursorPage,
} from "@reloop/db/pagination";
import * as schema from "@reloop/db/schema";
import { deriveDisplayStatus } from "@reloop/logs/lib/email-log-display-status";
import { resolveEmailSends } from "@reloop/logs/lib/email-send-origin";
import type { LogsModel } from "@reloop/logs/model/logs.model";
import {
	and,
	count,
	eq,
	gte,
	ilike,
	lte,
	or,
	type SQL,
	sql,
} from "drizzle-orm";
import { useLogger } from "evlog/elysia";

type EmailStatus = (typeof schema.emailStatusEnum.enumValues)[number];

// db.query.findMany aliases email_log and rewrites every column in the where
// clause to that alias, so a drizzle subquery would reference the unaliased
// "email_log" (500) and column refs to email_event would be rewritten too.
// Only the outer emailLog.id goes in as a column; email_event is named raw.
export function hasEventType(type: "opened" | "clicked"): SQL {
	return sql`exists (select 1 from "email_event" "ev" where "ev"."email_log_id" = ${schema.emailLog.id} and "ev"."type" = ${type})`;
}

export async function listEmailLogsController({
	query,
	organizationId,
}: {
	query: LogsModel.ListEmailLogsQuery;
	organizationId: string;
}): Promise<LogsModel.ListEmailLogsResponse> {
	const log = useLogger();
	const {
		page = 1,
		limit = 10,
		search,
		status,
		domain,
		api_key_id,
		start_date,
		end_date,
		recipient,
		cursor,
	} = query;
	// With a cursor, pagination is keyset-based and `page` is ignored.
	const position = cursor ? decodeCursor(cursor) : null;
	const offset = position ? 0 : (page - 1) * limit;

	log.info("Listing email logs", { query, organizationId });
	try {
		const conditions: SQL[] = [
			eq(schema.emailLog.organizationId, organizationId),
		];

		// opened/clicked are event types, not email_log.status enum values.
		if (status === "opened") {
			conditions.push(hasEventType("opened"));
		} else if (status === "clicked") {
			conditions.push(hasEventType("clicked"));
		} else if (status) {
			conditions.push(eq(schema.emailLog.status, status as EmailStatus));
		}

		if (domain) {
			const domainRecord = await db.query.domain.findFirst({
				where: and(
					eq(schema.domain.domain, domain),
					eq(schema.domain.organizationId, organizationId),
				),
			});
			if (domainRecord) {
				conditions.push(eq(schema.emailLog.domainId, domainRecord.id));
			} else {
				conditions.push(eq(schema.emailLog.domainId, "non-existent-domain-id"));
			}
		}

		if (api_key_id) {
			conditions.push(eq(schema.emailLog.apikeyId, api_key_id));
		}

		if (start_date) {
			conditions.push(gte(schema.emailLog.createdAt, new Date(start_date)));
		}

		if (end_date) {
			conditions.push(lte(schema.emailLog.createdAt, new Date(end_date)));
		}

		if (search) {
			conditions.push(
				or(
					ilike(schema.emailLog.subject, `%${search}%`),
					ilike(schema.emailLog.fromEmail, `%${search}%`),
				) as SQL,
			);
		}

		if (recipient) {
			// Postgres jsonb array-contains: to_emails @> '["addr"]'::jsonb
			conditions.push(
				sql`${schema.emailLog.toEmails} @> ${JSON.stringify([recipient])}::jsonb` as SQL,
			);
		}

		const whereClause = and(...conditions);
		if (!whereClause) {
			throw new Error("Where clause is required");
		}

		const totalResult = await db
			.select({ count: count() })
			.from(schema.emailLog)
			.where(whereClause);

		const total = totalResult[0]?.count || 0;

		const rows = await db.query.emailLog.findMany({
			where: position
				? and(whereClause, afterCursor(schema.emailLog, position))
				: whereClause,
			orderBy: cursorOrderBy(schema.emailLog),
			limit: limit + 1,
			offset: offset,
			with: {
				events: {
					columns: { type: true },
				},
			},
		});
		const { items: logs, hasMore, nextCursor } = toCursorPage(rows, limit);

		log.info("Email logs listed successfully", { count: logs.length, total });
		const sends = await resolveEmailSends(logs);
		// Project only the list-entry shape. Spreading the full row can leave
		// Date fields that confuse clients and response validation.
		// Status is the lifecycle display status (opened/clicked when tracked).
		return {
			object: "list",
			data: logs.map((entry) => {
				const send = sends.get(entry.id);
				return {
					id: entry.id,
					subject: entry.subject,
					fromEmail: entry.fromEmail,
					toEmails: (entry.toEmails ?? []) as string[],
					status: deriveDisplayStatus(
						entry.status,
						(entry.events ?? []).map((e) => e.type),
					),
					createdAt: entry.createdAt.toISOString(),
					hasAttachments: Array.isArray(entry.attachments)
						? entry.attachments.length > 0
						: false,
					source: send?.source ?? entry.source,
					origin: send?.origin ?? null,
				};
			}),
			total,
			page,
			limit,
			hasMore,
			nextCursor,
		};
	} catch (error) {
		log.error("Error listing email logs", {
			query,
			error: error instanceof Error ? error.message : String(error),
		});
		throw error;
	}
}
