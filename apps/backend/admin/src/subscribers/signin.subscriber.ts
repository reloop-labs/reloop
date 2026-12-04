import { sendSlackSigninNotification } from "@reloop/admin/services/slack/slack.service";
import { redis } from "@reloop/admin/utils/redis";
import { BusEvent, bus } from "@reloop/bus";
import { log } from "evlog";

const SIGNIN_DEDUP_TTL_SECONDS = 60;

async function alreadyNotified(key: string): Promise<boolean> {
	const existing = await redis.get(key);
	if (existing) return true;
	await redis.set(key, "1", SIGNIN_DEDUP_TTL_SECONDS);
	return false;
}

export async function initSigninSubscriber() {
	try {
		await bus.subscribe(
			BusEvent.USER_CREATED,
			async (payload) => {
				try {
					const dedupKey = `slack:signin:${payload.email}`;
					if (await alreadyNotified(dedupKey)) {
						log.warn(
							"server",
							`Duplicate USER_CREATED Slack alert for ${payload.email}, skipping`,
						);
						return;
					}

					await sendSlackSigninNotification({
						email: payload.email,
						fullName: payload.name || "User",
						userId: payload.id,
						isNewUser: true,
					});
				} catch (err) {
					log.error({
						error: err instanceof Error ? err.message : String(err),
						email: payload.email,
						message: "Failed to process USER_CREATED bus event for Slack alert",
					});
				}
			},
			{ queue: "admin-slack-worker" },
		);

		log.info("server", "Slack sign-in subscriber registered");
	} catch (error) {
		log.error({
			error: error instanceof Error ? error.message : String(error),
			message: "Failed to initialize sign-in subscriber for Slack alerts",
		});
	}
}
