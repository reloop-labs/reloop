CREATE TABLE IF NOT EXISTS "abuse_event" (
	"id" text PRIMARY KEY NOT NULL,
	"organization_id" text NOT NULL,
	"email_log_id" text,
	"source" text NOT NULL,
	"severity" text NOT NULL,
	"action" text NOT NULL,
	"strong_evidence" boolean DEFAULT false NOT NULL,
	"reasons" jsonb DEFAULT '[]'::jsonb NOT NULL,
	"evidence" jsonb DEFAULT '[]'::jsonb NOT NULL,
	"from_email" text,
	"subject" text,
	"recipient_count" integer,
	"urls" jsonb DEFAULT '[]'::jsonb NOT NULL,
	"body_excerpt" text,
	"status" text DEFAULT 'open' NOT NULL,
	"reviewed_by" text,
	"reviewed_at" timestamp with time zone,
	"review_note" text,
	"created_at" timestamp with time zone DEFAULT now() NOT NULL
);--> statement-breakpoint
DO $$ BEGIN
 ALTER TABLE "abuse_event" ADD CONSTRAINT "abuse_event_organization_id_organization_id_fk" FOREIGN KEY ("organization_id") REFERENCES "public"."organization"("id") ON DELETE cascade ON UPDATE no action;
EXCEPTION
 WHEN duplicate_object THEN null;
END $$;--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "abuse_event_idx_org_created" ON "abuse_event" USING btree ("organization_id","created_at" DESC);--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "abuse_event_idx_status_created" ON "abuse_event" USING btree ("status","created_at" DESC);--> statement-breakpoint
ALTER TABLE "organization" ADD COLUMN IF NOT EXISTS "restricted_at" timestamp with time zone;--> statement-breakpoint
ALTER TABLE "organization" ADD COLUMN IF NOT EXISTS "restricted_by" text;--> statement-breakpoint
ALTER TABLE "organization" ADD COLUMN IF NOT EXISTS "restriction_reason" text;--> statement-breakpoint
ALTER TABLE "organization" ADD COLUMN IF NOT EXISTS "restriction_message" text;--> statement-breakpoint
CREATE INDEX IF NOT EXISTS "organization_restricted_at_idx" ON "organization" USING btree ("restricted_at") WHERE "organization"."restricted_at" IS NOT NULL;--> statement-breakpoint
ALTER TABLE "admin_audit_log" ALTER COLUMN "actor_user_id" DROP NOT NULL;
