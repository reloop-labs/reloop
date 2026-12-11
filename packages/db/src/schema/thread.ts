import { createId } from "@paralleldrive/cuid2";
import { relations } from "drizzle-orm";
import {
	boolean,
	index,
	integer,
	pgTable,
	text,
	timestamp,
	varchar,
} from "drizzle-orm/pg-core";
import { organization } from "./auth";
import { mailbox } from "./inbox";

// Conversations live in the Dovecot mail store (apps/backend/dovecot). These
// tables hold what Reloop adds on top: label names and colors (messages carry
// a $Label_<id> keyword) and private notes on a conversation.

const createLabelId = () => `lbl_${createId()}`;
const createNoteId = () => `note_${createId()}`;

// ─── email_label ─────────────────────────────────────────────────────
export const emailLabel = pgTable(
	"email_label",
	{
		id: text("id")
			.$defaultFn(() => createLabelId())
			.primaryKey(),
		mailboxId: text("mailbox_id")
			.notNull()
			.references(() => mailbox.id, { onDelete: "cascade" }),
		organizationId: text("organization_id")
			.notNull()
			.references(() => organization.id, { onDelete: "cascade" }),
		name: varchar("name", { length: 100 }).notNull(),
		color: varchar("color", { length: 32 }).notNull().default("default"),
		createdAt: timestamp("created_at").notNull().defaultNow(),
		updatedAt: timestamp("updated_at")
			.notNull()
			.defaultNow()
			.$onUpdate(() => new Date()),
	},
	(table) => [
		index("email_label_idx_mailbox_id").on(table.mailboxId),
		index("email_label_idx_organization_id").on(table.organizationId),
	],
);

// ─── thread_note ─────────────────────────────────────────────────────
export const threadNote = pgTable(
	"thread_note",
	{
		id: text("id")
			.$defaultFn(() => createNoteId())
			.primaryKey(),
		/**
		 * Conversation ID (thr_...). Mail lives in Dovecot, so there is no
		 * thread row to reference; the inbox service checks the mailbox.
		 */
		threadId: text("thread_id").notNull(),
		organizationId: text("organization_id")
			.notNull()
			.references(() => organization.id, { onDelete: "cascade" }),
		content: text("content").notNull(),
		color: varchar("color", { length: 32 }).notNull().default("default"),
		isPinned: boolean("is_pinned").notNull().default(false),
		order: integer("order").notNull().default(0),
		createdAt: timestamp("created_at").notNull().defaultNow(),
		updatedAt: timestamp("updated_at")
			.notNull()
			.defaultNow()
			.$onUpdate(() => new Date()),
	},
	(table) => [
		index("thread_note_idx_thread_id").on(table.threadId),
		index("thread_note_idx_organization_id").on(table.organizationId),
	],
);

// ─── Relations ───────────────────────────────────────────────────────

export const emailLabelRelations = relations(emailLabel, ({ one }) => ({
	mailbox: one(mailbox, {
		fields: [emailLabel.mailboxId],
		references: [mailbox.id],
	}),
	organization: one(organization, {
		fields: [emailLabel.organizationId],
		references: [organization.id],
	}),
}));

export const threadNoteRelations = relations(threadNote, ({ one }) => ({
	organization: one(organization, {
		fields: [threadNote.organizationId],
		references: [organization.id],
	}),
}));
