import { CreditErrors } from "@reloop/credits/error/credits.error-response";
import {
	claimWebhookDelivery,
	completeWebhookDelivery,
	creditsRedis,
	type DedupeStore,
	releaseWebhookDelivery,
} from "@reloop/credits/lib/idempotency";
import {
	verifyPolarWebhook,
	WebhookVerificationError,
} from "@reloop/credits/lib/polar";
import { handlePolarWebhookEvent } from "@reloop/credits/lib/polar-webhook";
import { CreditsModel } from "@reloop/credits/model/credits.model";
import { Elysia } from "elysia";
import { log } from "evlog";

/**
 * Verify, dedupe by `webhook-id`, then apply. A delivery is recorded as done
 * only after it applied, so a failed attempt (500) is retried by Polar, while
 * a replay of a processed one (within the signature window or later) is a
 * no-op.
 */
export async function processPolarWebhook(args: {
	body: string;
	headers: Record<string, string>;
	store?: DedupeStore;
	secret?: string;
	/** Tests swap the handler to observe how often it runs. */
	handle?: typeof handlePolarWebhookEvent;
}): Promise<{ received: true; duplicate?: true }> {
	const store = args.store ?? creditsRedis;
	const handle = args.handle ?? handlePolarWebhookEvent;
	let event: ReturnType<typeof verifyPolarWebhook>;
	try {
		event = verifyPolarWebhook({
			body: args.body,
			headers: args.headers,
			secret: args.secret,
		});
	} catch (error) {
		if (error instanceof WebhookVerificationError) {
			throw CreditErrors.webhookInvalid();
		}
		throw error;
	}

	// The signature covers webhook-id, so it cannot be swapped to dodge this.
	const claim = await claimWebhookDelivery(
		store,
		args.headers["webhook-id"] ?? "",
	);
	if (claim.state === "done") {
		log.info({ message: "Duplicate Polar webhook ignored", type: event.type });
		return { received: true, duplicate: true };
	}
	if (claim.state === "in_progress") throw CreditErrors.webhookInProgress();

	try {
		const result = await handle(event);
		if (!result.ok) {
			log.warn({
				message: "Polar webhook accepted but not applied",
				reason: result.reason,
				type: event.type,
			});
		}
	} catch (error) {
		if (claim.state === "claimed") {
			await releaseWebhookDelivery(store, claim.key);
		}
		throw error;
	}
	if (claim.state === "claimed") {
		await completeWebhookDelivery(store, claim.key);
	}
	return { received: true };
}

export const polarWebhookRoute = new Elysia().post(
	"/v1/webhooks/polar",
	async ({ request }) => {
		const body = await request.text();
		const headers = {
			"webhook-id": request.headers.get("webhook-id") ?? "",
			"webhook-timestamp": request.headers.get("webhook-timestamp") ?? "",
			"webhook-signature": request.headers.get("webhook-signature") ?? "",
		};
		await processPolarWebhook({ body, headers });
		return { received: true as const };
	},
	{
		parse: "none",
		response: {
			200: CreditsModel.webhookAccepted,
		},
		detail: {
			tags: ["Billing"],
			summary: "Polar webhook",
			description:
				"Receives Polar subscription and customer events. Signature is verified with POLAR_WEBHOOK_SECRET.",
		},
	},
);
