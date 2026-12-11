import { bus } from "@reloop/bus";
import { RedisCache } from "@reloop/cache/redis-client";
import { db } from "@reloop/db/client";
import { log } from "evlog";
import { inboxConfig } from "../inbox.config";

export const redis = new RedisCache("inbox");

export async function loader() {
	try {
		await redis.healthCheck();
		log.info("redis", "Redis connected");
		await db.execute("SELECT 1 as test");
		log.info("postgres", "Postgres connected");

		await bus.connect(inboxConfig.NATS_URL);
		log.info("nats", "NATS connected");

		await bus.ensureStream("kumomta-inbound", ["kumomta.inbound_received"]);
		log.info("nats", "kumomta-inbound JetStream ready");

		// Inbound mail is no longer ingested from NATS: the inbound KumoMTA
		// delivers to Dovecot, which reports deliveries to
		// /internal/mail-events (lib/mailstore/events.ts).

		log.info("loader", "Inbox service loader initialized");
	} catch (e) {
		log.error({
			message: "Error during inbox service initialization",
			error: e instanceof Error ? e.message : String(e),
		});
	}
}
