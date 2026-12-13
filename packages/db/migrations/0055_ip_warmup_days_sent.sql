-- Warmup now advances on days an IP sent mail, not on calendar days.
ALTER TABLE "ip_warmup" ADD COLUMN "days_sent" integer DEFAULT 0 NOT NULL;--> statement-breakpoint
-- daily_window_start only moved when an IP was considered for a send, so this
-- keeps the current day for IPs in use and puts idle ones back on day 1.
UPDATE "ip_warmup"
SET "days_sent" = GREATEST(0, "daily_window_start"::date - "started_at"::date)
WHERE "started_at" IS NOT NULL;
