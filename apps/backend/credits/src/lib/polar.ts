import { WebhookVerificationError } from "@polar-sh/sdk/webhooks";
import { creditsConfig } from "@reloop/credits/credits.config";
import { log } from "evlog";
import { Webhook } from "standardwebhooks";
import {
	createOrGetPolarCustomer,
	createPolarCheckout,
	createPolarCustomerPortal,
	ingestPolarEmailEvents,
	isPolarMissingCustomerError,
	isPolarMissingSubscriptionError,
	isPolarPaymentFailedError,
	listPolarOneTimeProducts,
	listPolarProducts,
	updatePolarSubscription,
} from "./polar-http";

export type PolarCustomer = {
	id: string;
	externalId: string | null;
	email: string | null;
};

export type PolarCheckout = {
	id: string;
	url: string;
};

export type PolarPortal = {
	url: string;
};

export type PolarProductRef = {
	id: string;
	name: string;
	metadata: Record<string, unknown>;
};

export type PolarBillingPort = {
	enabled: boolean;
	listProducts(): Promise<PolarProductRef[]>;
	listOneTimeProducts(): Promise<PolarProductRef[]>;
	createOrGetCustomer(input: {
		externalId: string;
		email: string;
		name: string;
	}): Promise<PolarCustomer>;
	createCheckout(input: {
		productId: string;
		externalCustomerId: string;
		customerId?: string;
		customerEmail?: string;
		successUrl: string;
		returnUrl?: string;
		metadata: Record<string, string>;
		priceCents?: number;
		allowDiscountCodes?: boolean;
	}): Promise<PolarCheckout>;
	createCustomerPortal(input: { customerId: string }): Promise<PolarPortal>;
	updateSubscription(input: {
		subscriptionId: string;
		productId: string;
	}): Promise<{ id: string }>;
	ingestEmailEvents(input: {
		externalCustomerId: string;
		count: number;
		/** Stable id of the charge (email log / inbound email), for dedupe. */
		idempotencyKey: string;
	}): Promise<void>;
};

export const livePolarBilling: PolarBillingPort = {
	enabled:
		creditsConfig.BILLING_ENABLED && Boolean(creditsConfig.POLAR_ACCESS_TOKEN),

	listProducts: listPolarProducts,
	listOneTimeProducts: listPolarOneTimeProducts,

	createOrGetCustomer: createOrGetPolarCustomer,

	createCheckout: createPolarCheckout,
	createCustomerPortal: createPolarCustomerPortal,
	updateSubscription: updatePolarSubscription,
	ingestEmailEvents: ingestPolarEmailEvents,
};

function polarSignatureHeaders(
	headers: Record<string, string>,
): Record<string, string> {
	const lower: Record<string, string> = {};
	for (const [key, value] of Object.entries(headers)) {
		lower[key.toLowerCase()] = value;
	}
	return {
		"webhook-id": lower["webhook-id"] ?? "",
		"webhook-timestamp": lower["webhook-timestamp"] ?? "",
		"webhook-signature": lower["webhook-signature"] ?? "",
	};
}

function polarSignatureMatches(
	body: string,
	headers: Record<string, string>,
	librarySecret: string,
): boolean {
	try {
		new Webhook(librarySecret).verify(body, headers);
		return true;
	} catch {
		return false;
	}
}

/**
 * Whether a secret env var is set, safe to log. Never include any part of the
 * value (not even a prefix or suffix: token prefixes identify the account and
 * shorten brute force), and not its length either.
 */
export function describeSecretEnv(raw: string | undefined): {
	set: boolean;
	hadWhitespace: boolean;
	looksLikeStandardWebhooks: boolean;
} {
	const value = raw ?? "";
	const trimmed = value.trim();
	return {
		set: trimmed.length > 0,
		hadWhitespace: value !== trimmed,
		looksLikeStandardWebhooks: trimmed.startsWith("whsec_"),
	};
}

/** Billing config for the boot log. Secrets are reduced to set / not set. */
export function polarEnvSnapshot(): Record<string, unknown> {
	return {
		BILLING_ENABLED: creditsConfig.BILLING_ENABLED,
		POLAR_SERVER: creditsConfig.POLAR_SERVER,
		BASE_URL: creditsConfig.BASE_URL,
		POLAR_ACCESS_TOKEN: describeSecretEnv(process.env.POLAR_ACCESS_TOKEN),
		POLAR_WEBHOOK_SECRET: describeSecretEnv(process.env.POLAR_WEBHOOK_SECRET),
	};
}

function parsePolarWebhookBody(body: string): {
	type: string;
	data: Record<string, unknown>;
} {
	const parsed = JSON.parse(body) as {
		type?: string;
		data?: Record<string, unknown>;
	};
	if (typeof parsed.type === "string" && parsed.data) {
		return { type: parsed.type, data: parsed.data };
	}
	throw new Error("Polar webhook payload is missing type or data");
}

export function verifyPolarWebhook(args: {
	body: string;
	headers: Record<string, string>;
	secret?: string;
}): { type: string; data: Record<string, unknown> } {
	const secret = (args.secret ?? creditsConfig.POLAR_WEBHOOK_SECRET).trim();
	const headers = polarSignatureHeaders(args.headers);

	if (!secret) {
		log.warn({
			message: "Polar webhook signature rejected",
			reason: "POLAR_WEBHOOK_SECRET is not set",
		});
		throw new WebhookVerificationError("POLAR_WEBHOOK_SECRET is not set");
	}

	// Polar HMAC (secrets before 8 Sep 2026): UTF-8 bytes of the full secret,
	// base64-encoded for Standard Webhooks. Newer secrets are Standard
	// Webhooks: pass the dashboard secret (often `whsec_…`) as-is.
	const polarHmacSecret = Buffer.from(secret, "utf-8").toString("base64");
	const matchedAsIs = polarSignatureMatches(args.body, headers, secret);
	const matchedPolarHmac =
		!matchedAsIs && polarSignatureMatches(args.body, headers, polarHmacSecret);
	const verified = matchedAsIs || matchedPolarHmac;

	if (!verified) {
		log.warn({
			message: "Polar webhook signature rejected",
			reason: "No matching signature found",
			webhookHeaders: {
				hasWebhookId: Boolean(headers["webhook-id"]),
				hasTimestamp: Boolean(headers["webhook-timestamp"]),
				hasSignature: Boolean(headers["webhook-signature"]),
			},
		});
		throw new WebhookVerificationError("No matching signature found");
	}

	return parsePolarWebhookBody(args.body);
}

export {
	isPolarMissingCustomerError,
	isPolarMissingSubscriptionError,
	isPolarPaymentFailedError,
	WebhookVerificationError,
};
