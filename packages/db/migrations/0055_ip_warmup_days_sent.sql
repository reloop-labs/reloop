-- Warmup now advances on days an IP sent mail, not on calendar days. Which days
-- an IP sent on was never recorded, and guessing from dates could give a cold IP
-- a high daily limit, so warmups still in progress start again at day 1. Finished
-- warmups keep status 'completed' and stay without a limit.
ALTER TABLE "ip_warmup" ADD COLUMN "days_sent" integer DEFAULT 0 NOT NULL;
