import { createId } from "@paralleldrive/cuid2";
import {
	boolean,
	index,
	integer,
	jsonb,
	pgTable,
	text,
	timestamp,
} from "drizzle-orm/pg-core";
import { organization } from "./auth";

const createAbuseEventId = () => `abe_${createId()}`;

/**
 * abuse_event — one row per `abuse.suspected` event (phishing / scam
 * detection on API or SMTP sends, and reputation escalations). Written by
 * the admin service; platform admins review them in the console's abuse
 * queue. Enough of the message is kept (subject, links, a text excerpt) to
 * judge it without opening the email.
 */
export const abuseEvent = pgTable(
	"abuse_event",
	{
		id: text("id")
			.$defaultFn(() => createAbuseEventId())
			.primaryKey(),
		organizationId: text("organization_id")
			.notNull()
			.references(() => organization.id, { onDelete: "cascade" }),
		emailLogId: text("email_log_id"),
		/** `api` | `smtp` | `reputation` */
		source: text("source").$type<"api" | "smtp" | "reputation">().notNull(),
		/** `medium` | `high` */
		severity: text("severity").$type<"medium" | "high">().notNull(),
		/** `blocked` | `allowed` */
		action: text("action").$type<"blocked" | "allowed">().notNull(),
		strongEvidence: boolean("strong_evidence").notNull().default(false),
		reasons: jsonb("reasons").$type<string[]>().notNull().default([]),
		/** Machine codes, e.g. `credential_form`, `dbl_link:<host>:<code>`. */
		evidence: jsonb("evidence").$type<string[]>().notNull().default([]),
		fromEmail: text("from_email"),
		subject: text("subject"),
		recipientCount: integer("recipient_count"),
		urls: jsonb("urls").$type<string[]>().notNull().default([]),
		/** Plain text, at most 2000 characters. */
		bodyExcerpt: text("body_excerpt"),
		/** `open` | `dismissed` | `actioned` */
		status: text("status")
			.$type<"open" | "dismissed" | "actioned">()
			.notNull()
			.default("open"),
		reviewedBy: text("reviewed_by"),
		reviewedAt: timestamp("reviewed_at", { withTimezone: true }),
		reviewNote: text("review_note"),
		createdAt: timestamp("created_at", { withTimezone: true })
			.notNull()
			.defaultNow(),
	},
	(table) => [
		index("abuse_event_idx_org_created").on(
			table.organizationId,
			table.createdAt.desc(),
		),
		index("abuse_event_idx_status_created").on(
			table.status,
			table.createdAt.desc(),
		),
	],
);

export type AbuseEvent = typeof abuseEvent.$inferSelect;
