/**
 * Polar webhook fixtures (test/fixtures/polar/*.json), shaped like Polar's
 * delivered payloads (snake_case, nested customer/product), with
 * placeholders filled per test so every case runs against a fresh org.
 */
import { Webhook } from "standardwebhooks";
import orderTemplate from "./fixtures/polar/order.json";
import subscriptionTemplate from "./fixtures/polar/subscription.json";

export type PolarEvent = { type: string; data: Record<string, unknown> };

function fill(template: unknown, values: Record<string, string>): PolarEvent {
	let json = JSON.stringify(template);
	for (const [key, value] of Object.entries(values)) {
		json = json.split(`__${key}__`).join(value);
	}
	return JSON.parse(json) as PolarEvent;
}

export function subscriptionEvent(opts: {
	orgId: string;
	status: string;
	plan: string;
	periodStart: Date;
	periodEnd: Date;
	type?: string;
	subscriptionId?: string;
	customerId?: string;
}): PolarEvent {
	const event = fill(subscriptionTemplate, {
		ORG_ID: opts.orgId,
		STATUS: opts.status,
		PLAN: opts.plan,
		PERIOD_START: opts.periodStart.toISOString(),
		PERIOD_END: opts.periodEnd.toISOString(),
		SUBSCRIPTION_ID: opts.subscriptionId ?? `sub_${opts.orgId}`,
		CUSTOMER_ID: opts.customerId ?? `cus_${opts.orgId}`,
	});
	if (opts.type) event.type = opts.type;
	return event;
}

export function orderEvent(opts: {
	orgId: string;
	type?: string;
	orderId?: string;
	customerId?: string;
	data?: Record<string, unknown>;
	metadata?: Record<string, unknown> | null;
}): PolarEvent {
	const event = fill(orderTemplate, {
		ORG_ID: opts.orgId,
		ORDER_ID: opts.orderId ?? `ord_${crypto.randomUUID()}`,
		CUSTOMER_ID: opts.customerId ?? `cus_${opts.orgId}`,
	});
	if (opts.type) event.type = opts.type;
	Object.assign(event.data, opts.data ?? {});
	if (opts.metadata === null) {
		event.data.metadata = {};
	} else if (opts.metadata) {
		event.data.metadata = {
			...(event.data.metadata as Record<string, unknown>),
			...opts.metadata,
		};
	}
	return event;
}

/** A delivery as Polar sends it: raw body plus Standard Webhooks headers. */
export function signedDelivery(
	event: PolarEvent,
	secret: string,
	webhookId = `msg_${crypto.randomUUID()}`,
): { body: string; headers: Record<string, string> } {
	const body = JSON.stringify(event);
	const timestamp = new Date();
	return {
		body,
		headers: {
			"webhook-id": webhookId,
			"webhook-timestamp": Math.floor(timestamp.getTime() / 1000).toString(),
			"webhook-signature": new Webhook(secret).sign(webhookId, timestamp, body),
		},
	};
}

/** In-memory stand-in for the Redis dedupe store. */
export function memoryStore() {
	const values = new Map<string, unknown>();
	return {
		values,
		async setIfAbsent(key: string, value: unknown): Promise<boolean> {
			if (values.has(key)) return false;
			values.set(key, value);
			return true;
		},
		async get<T>(key: string): Promise<T | undefined> {
			return values.get(key) as T | undefined;
		},
		async setStrict(key: string, value: unknown): Promise<void> {
			values.set(key, value);
		},
		async delete(key: string): Promise<void> {
			values.delete(key);
		},
	};
}
