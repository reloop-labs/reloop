import { createId } from "@paralleldrive/cuid2";
import { relations, sql } from "drizzle-orm";
import {
	bigint,
	index,
	jsonb,
	pgEnum,
	pgTable,
	text,
	timestamp,
	uniqueIndex,
	varchar,
} from "drizzle-orm/pg-core";
import { apikey } from "./api-key";
import { organization, user } from "./auth";
import { domain } from "./domain";

// Custom ID generation function with prefix
const createEmailLogId = () => `eml_${createId()}`;

// Email status enum
export const emailStatusEnum = pgEnum("email_status", [
	"pending",
	"sent",
	"delivered",
	"failed",
	"bounced",
	"spam",
	"archived",
]);

// Email priority enum
export const emailPriorityEnum = pgEnum("email_priority", [
	"low",
	"normal",
	"high",
	"urgent",
]);

export const emailSendSourceEnum = pgEnum("email_send_source", [
	"transactional",
	"campaign",
	"automation",
	"smtp",
]);

export type EmailSendSource = (typeof emailSendSourceEnum.enumValues)[number];

export type EmailLogTag = { name: string; value: string };

// Email event type enum
export const emailEventTypeEnum = pgEnum("email_event_type", [
	"sent",
	"delivered",
	"opened",
	"clicked",
	"bounced",
	"complaint",
	"unsubscribed",
	"deferred",
]);

// Email sending log table
export const emailLog = pgTable(
	"email_log",
	{
		id: text("id")
			.$defaultFn(() => createEmailLogId())
			.primaryKey(),
		messageId: varchar("message_id", { length: 500 }).notNull().unique(),
		/** Original RFC 5322 Message-ID header (client-controlled, not unique). */
		rfcMessageId: varchar("rfc_message_id", { length: 500 }),
		organizationId: text("organization_id")
			.notNull()
			.references(() => organization.id, { onDelete: "cascade" }),
		domainId: text("domain_id")
			.notNull()
			.references(() => domain.id, { onDelete: "cascade" }),
		userId: text("user_id").references(() => user.id, { onDelete: "cascade" }),
		apikeyId: text("apikey_id").references(() => apikey.id, {
			onDelete: "cascade",
		}),
		fromEmail: varchar("from_email", { length: 255 }).notNull(),
		fromName: varchar("from_name", { length: 255 }),
		toEmails: jsonb("to_emails").$type<string[]>().notNull(),
		ccEmails: jsonb("cc_emails").$type<string[]>(),
		bccEmails: jsonb("bcc_emails").$type<string[]>(),
		replyTo: varchar("reply_to", { length: 255 }),
		subject: text("subject").notNull(),
		textBody: text("text_body"),
		htmlBody: text("html_body"),
		/** Full SMTP MIME blob when available (KumoMTA log-incoming). */
		rawMessage: text("raw_message"),
		/** Outbound file metadata (filename + storage path). Bytes live in the upload store. */
		attachments: jsonb("attachments")
			.$type<
				Array<{
					id: string;
					filename: string;
					contentType: string;
					size: number;
					storagePath: string;
					contentDisposition?: string | null;
					contentId?: string | null;
				}>
			>()
			.notNull()
			.default([]),
		/** Client idempotency key (API Idempotency-Key header). Unique per org. */
		idempotencyKey: varchar("idempotency_key", { length: 500 }),
		status: emailStatusEnum("status").notNull().default("pending"),
		priority: emailPriorityEnum("priority").notNull().default("normal"),
		/**
		 * How this message entered Reloop: API/dashboard (transactional),
		 * a campaign broadcast, an automation workflow, or SMTP inject.
		 */
		source: emailSendSourceEnum("source").notNull().default("transactional"),
		tags: jsonb("tags").$type<EmailLogTag[]>().notNull().default([]),
		errorMessage: text("error_message"),
		provider: varchar("provider", { length: 100 }).notNull().default("postfix"),
		providerMessageId: varchar("provider_message_id", { length: 500 }),
		size: bigint("size", { mode: "number" }).notNull().default(0),
		headers: jsonb("headers").$type<Record<string, string>>(),
		sentAt: timestamp("sent_at"),
		deliveredAt: timestamp("delivered_at"),
		failedAt: timestamp("failed_at"),
		createdAt: timestamp("created_at").notNull().defaultNow(),
		updatedAt: timestamp("updated_at")
			.notNull()
			.defaultNow()
			.$onUpdate(() => new Date()),
	},
	(table) => [
		index("email_log_idx_message_id").on(table.messageId),
		index("email_log_idx_rfc_message_id").on(table.rfcMessageId),
		index("email_log_idx_provider_message_id").on(table.providerMessageId),
		index("email_log_idx_organization_id").on(table.organizationId),
		index("email_log_idx_domain_id").on(table.domainId),
		index("email_log_idx_from_email").on(table.fromEmail),
		index("email_log_idx_status").on(table.status),
		index("email_log_idx_provider").on(table.provider),
		index("email_log_idx_sent_at").on(table.sentAt),
		index("email_log_idx_created_at").on(table.createdAt),
		index("email_log_idx_org_status").on(table.organizationId, table.status),
		// Per-org email lists over a time window (admin "Sending today").
		// Build with scripts/create-email-log-org-created-index-concurrently.sql.
		index("email_log_idx_org_created_at").on(
			table.organizationId,
			table.createdAt.desc(),
		),
		index("email_log_idx_domain_status").on(table.domainId, table.status),
		uniqueIndex("email_log_uidx_org_idempotency_key")
			.on(table.organizationId, table.idempotencyKey)
			.where(sql`${table.idempotencyKey} is not null`),
	],
);

// Email event table
export const emailEvent = pgTable(
	"email_event",
	{
		id: text("id")
			.$defaultFn(() => `ev_${createId()}`)
			.primaryKey(),
		emailLogId: text("email_log_id")
			.notNull()
			.references(() => emailLog.id, { onDelete: "cascade" }),
		type: emailEventTypeEnum("type").notNull(),
		metadata: jsonb("metadata").$type<Record<string, any>>(),
		/**
		 * Raw headers of the open-pixel or click request (credentials removed),
		 * kept so `metadata` can be re-derived when parsing rules improve.
		 */
		requestHeaders: jsonb("request_headers").$type<Record<string, string>>(),
		/** Address the open/click request came from. */
		clientIp: text("client_ip"),
		createdAt: timestamp("created_at").notNull().defaultNow(),
	},
	(table) => [
		index("email_event_idx_email_log_id").on(table.emailLogId),
		index("email_event_idx_type").on(table.type),
		index("email_event_idx_created_at").on(table.createdAt),
	],
);

export const emailLogRelations = relations(emailLog, ({ one, many }) => ({
	organization: one(organization, {
		fields: [emailLog.organizationId],
		references: [organization.id],
	}),
	domain: one(domain, {
		fields: [emailLog.domainId],
		references: [domain.id],
	}),
	events: many(emailEvent),
}));

export const emailEventRelations = relations(emailEvent, ({ one }) => ({
	emailLog: one(emailLog, {
		fields: [emailEvent.emailLogId],
		references: [emailLog.id],
	}),
}));

export const emailLogTables = {
	emailLog,
	emailEvent,
} as const;

export type EmailLogTable = typeof emailLogTables;
