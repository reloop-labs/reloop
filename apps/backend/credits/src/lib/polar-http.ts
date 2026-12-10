import { creditsConfig } from "@reloop/credits/credits.config";
import type {
	PolarCheckout,
	PolarCustomer,
	PolarPortal,
	PolarProductRef,
} from "./polar";

const POLAR_API = {
	production: "https://api.polar.sh",
	sandbox: "https://sandbox-api.polar.sh",
} as const;

export class PolarHttpError extends Error {
	constructor(
		readonly status: number,
		readonly path: string,
		readonly body: string,
	) {
		super(`Polar ${status} ${path}: ${body.slice(0, 500)}`);
		this.name = "PolarHttpError";
	}
}

export function isPolarMissingCustomerError(error: unknown): boolean {
	return (
		error instanceof PolarHttpError &&
		(error.status === 404 || error.status === 422) &&
		/customer does not exist/i.test(error.body)
	);
}

export function isPolarPaymentFailedError(error: unknown): boolean {
	return error instanceof PolarHttpError && error.status === 402;
}

export function isPolarMissingSubscriptionError(error: unknown): boolean {
	return (
		error instanceof PolarHttpError &&
		(error.status === 404 ||
			(error.status === 422 && /subscription/i.test(error.body)))
	);
}

function asRecord(value: unknown): Record<string, unknown> | null {
	if (!value || typeof value !== "object" || Array.isArray(value)) return null;
	return value as Record<string, unknown>;
}

function str(value: unknown): string | undefined {
	return typeof value === "string" && value.length > 0 ? value : undefined;
}

function field(
	data: Record<string, unknown>,
	camel: string,
	snake: string,
): unknown {
	return data[camel] ?? data[snake];
}

export function parsePolarProductRefs(payload: unknown): PolarProductRef[] {
	const root = asRecord(payload);
	const items = root?.items;
	if (!Array.isArray(items)) return [];

	const products: PolarProductRef[] = [];
	for (const item of items) {
		const rec = asRecord(item);
		if (!rec) continue;
		const id = str(rec.id);
		const name = str(rec.name);
		if (!id || !name) continue;
		products.push({
			id,
			name,
			metadata: asRecord(rec.metadata) ?? {},
		});
	}
	return products;
}

export function parsePolarCustomer(payload: unknown): PolarCustomer {
	const rec = asRecord(payload);
	const id = rec ? str(rec.id) : undefined;
	if (!id) {
		throw new Error("Polar customer response did not include an id");
	}
	return {
		id,
		externalId: rec
			? (str(field(rec, "externalId", "external_id")) ?? null)
			: null,
		email: rec ? (str(rec.email) ?? null) : null,
	};
}

export function parsePolarCheckout(payload: unknown): PolarCheckout {
	const rec = asRecord(payload);
	const id = rec ? str(rec.id) : undefined;
	const url = rec ? str(rec.url) : undefined;
	if (!id || !url) {
		throw new Error("Polar checkout did not return a URL");
	}
	return { id, url };
}

export function parsePolarOwnerMemberId(payload: unknown): string | null {
	const items = asRecord(payload)?.items;
	if (!Array.isArray(items)) return null;
	let fallback: string | null = null;
	for (const item of items) {
		const rec = asRecord(item);
		if (!rec) continue;
		const id = str(rec.id);
		if (!id) continue;
		const role = str(rec.role);
		if (role === "owner") return id;
		if (!fallback) fallback = id;
	}
	return fallback;
}

export function parsePolarPortal(payload: unknown): PolarPortal {
	const rec = asRecord(payload);
	const url = rec
		? str(field(rec, "customerPortalUrl", "customer_portal_url"))
		: undefined;
	if (!url) {
		throw new Error("Polar customer session did not return a portal URL");
	}
	return { url };
}

function polarBaseUrl(): string {
	return POLAR_API[creditsConfig.POLAR_SERVER];
}

async function polarRequest(
	path: string,
	init?: RequestInit,
): Promise<{ status: number; json: unknown }> {
	const headers = new Headers(init?.headers);
	headers.set("authorization", `Bearer ${creditsConfig.POLAR_ACCESS_TOKEN}`);
	headers.set("accept", "application/json");
	if (init?.body && !headers.has("content-type")) {
		headers.set("content-type", "application/json");
	}

	const res = await fetch(`${polarBaseUrl()}${path}`, {
		...init,
		headers,
	});
	const text = await res.text();
	let json: unknown = null;
	if (text) {
		try {
			json = JSON.parse(text);
		} catch {
			json = text;
		}
	}
	return { status: res.status, json };
}

export async function polarJson(
	path: string,
	init?: RequestInit,
): Promise<unknown> {
	const { status, json } = await polarRequest(path, init);
	if (status >= 400) {
		const body =
			typeof json === "string"
				? json
				: json == null
					? ""
					: JSON.stringify(json);
		throw new PolarHttpError(status, path, body);
	}
	return json;
}

export async function polarJsonOrNotFound(
	path: string,
	init?: RequestInit,
): Promise<unknown | null> {
	const { status, json } = await polarRequest(path, init);
	if (status === 404) return null;
	if (status >= 400) {
		const body =
			typeof json === "string"
				? json
				: json == null
					? ""
					: JSON.stringify(json);
		throw new PolarHttpError(status, path, body);
	}
	return json;
}

export async function listPolarProducts(): Promise<PolarProductRef[]> {
	return listPolarProductsByKind({ recurring: true });
}

export async function listPolarOneTimeProducts(): Promise<PolarProductRef[]> {
	return listPolarProductsByKind({ recurring: false });
}

async function listPolarProductsByKind(args: {
	recurring: boolean;
}): Promise<PolarProductRef[]> {
	const products: PolarProductRef[] = [];
	let page = 1;
	while (true) {
		const query = new URLSearchParams({
			is_archived: "false",
			is_recurring: String(args.recurring),
			limit: "100",
			page: String(page),
		});
		const payload = await polarJson(`/v1/products/?${query.toString()}`);
		const pageItems = parsePolarProductRefs(payload);
		products.push(...pageItems);

		const pagination = asRecord(asRecord(payload)?.pagination);
		const maxPage = Number(pagination?.max_page ?? pagination?.maxPage ?? page);
		if (pageItems.length === 0 || page >= maxPage) break;
		page += 1;
	}
	return products;
}

export async function getPolarCustomerByExternalId(
	externalId: string,
): Promise<PolarCustomer | null> {
	const payload = await polarJsonOrNotFound(
		`/v1/customers/external/${encodeURIComponent(externalId)}`,
	);
	return payload ? parsePolarCustomer(payload) : null;
}

/**
 * Polar customer identity is Reloop org id (`external_id`).
 * Top-level Polar `email` stays unset so two orgs can share one inbox;
 * the billing address lives on the team owner.
 */
export function polarTeamCustomerCreateBody(input: {
	externalId: string;
	email: string;
	name: string;
}): Record<string, unknown> {
	return {
		type: "team",
		name: input.name,
		external_id: input.externalId,
		metadata: { organization_id: input.externalId },
		owner: {
			email: input.email,
			name: input.name,
			external_id: input.externalId,
		},
	};
}

export async function createPolarCustomer(input: {
	externalId: string;
	email: string;
	name: string;
}): Promise<PolarCustomer> {
	const payload = await polarJson("/v1/customers/", {
		method: "POST",
		body: JSON.stringify(polarTeamCustomerCreateBody(input)),
	});
	return parsePolarCustomer(payload);
}

export async function createOrGetPolarCustomer(input: {
	externalId: string;
	email: string;
	name: string;
}): Promise<PolarCustomer> {
	const byExternal = await getPolarCustomerByExternalId(input.externalId);
	if (byExternal) return byExternal;
	return createPolarCustomer(input);
}

type PolarCheckoutInput = {
	productId: string;
	externalCustomerId: string;
	customerId?: string;
	customerEmail?: string;
	successUrl: string;
	returnUrl?: string;
	metadata: Record<string, string>;
	/** Fixed ad-hoc price in US cents, replacing the product's catalog price. */
	priceCents?: number;
	/** False hides the discount code field (credit packs are never discounted). */
	allowDiscountCodes?: boolean;
};

export function polarCheckoutBody(
	input: PolarCheckoutInput,
): Record<string, unknown> {
	const body: Record<string, unknown> = {
		products: [input.productId],
		success_url: input.successUrl,
		metadata: input.metadata,
	};
	if (input.allowDiscountCodes === false) body.allow_discount_codes = false;
	if (input.priceCents != null) {
		body.prices = {
			[input.productId]: [
				{
					amount_type: "fixed",
					price_amount: input.priceCents,
					price_currency: "usd",
				},
			],
		};
	}
	if (input.returnUrl) body.return_url = input.returnUrl;
	if (input.customerId) {
		body.customer_id = input.customerId;
	} else {
		body.external_customer_id = input.externalCustomerId;
	}
	return body;
}

export async function createPolarCheckout(
	input: PolarCheckoutInput,
): Promise<PolarCheckout> {
	const payload = await polarJson("/v1/checkouts/", {
		method: "POST",
		body: JSON.stringify(polarCheckoutBody(input)),
	});
	return parsePolarCheckout(payload);
}

export async function updatePolarSubscription(input: {
	subscriptionId: string;
	productId: string;
}): Promise<{ id: string }> {
	const payload = await polarJson(
		`/v1/subscriptions/${encodeURIComponent(input.subscriptionId)}`,
		{
			method: "PATCH",
			body: JSON.stringify({
				product_id: input.productId,
				proration_behavior: "invoice",
			}),
		},
	);
	const rec =
		payload && typeof payload === "object"
			? (payload as { id?: unknown })
			: null;
	const id = rec && typeof rec.id === "string" ? rec.id : null;
	if (!id) {
		throw new Error("Polar subscription update did not return an id");
	}
	return { id };
}

export async function getPolarOwnerMemberId(
	customerId: string,
): Promise<string | null> {
	const query = new URLSearchParams({ role: "owner", limit: "10" });
	const owners = await polarJsonOrNotFound(
		`/v1/customers/${encodeURIComponent(customerId)}/members?${query.toString()}`,
	);
	const ownerId = parsePolarOwnerMemberId(owners);
	if (ownerId) return ownerId;

	const members = await polarJsonOrNotFound(
		`/v1/customers/${encodeURIComponent(customerId)}/members?limit=10`,
	);
	return parsePolarOwnerMemberId(members);
}

export async function createPolarCustomerPortal(input: {
	customerId: string;
}): Promise<PolarPortal> {
	const memberId = await getPolarOwnerMemberId(input.customerId);
	const body: Record<string, unknown> = {
		customer_id: input.customerId,
	};
	if (memberId) body.member_id = memberId;
	const payload = await polarJson("/v1/customer-sessions/", {
		method: "POST",
		body: JSON.stringify(body),
	});
	return parsePolarPortal(payload);
}

/**
 * Polar meter events for `count` charged emails. Each event carries a stable
 * `external_id` (`<idempotencyKey>:<n>`) so Polar drops duplicates when the
 * same charge is metered twice (a redelivered bus event or a retried call).
 */
export function polarEmailEventsBody(input: {
	externalCustomerId: string;
	count: number;
	idempotencyKey: string;
}): {
	events: { name: string; external_customer_id: string; external_id: string }[];
} {
	return {
		events: Array.from({ length: Math.max(0, input.count) }, (_, n) => ({
			name: "email_sent",
			external_customer_id: input.externalCustomerId,
			external_id: `${input.idempotencyKey}:${n}`,
		})),
	};
}

export async function ingestPolarEmailEvents(input: {
	externalCustomerId: string;
	count: number;
	idempotencyKey: string;
}): Promise<void> {
	if (input.count <= 0) return;
	await polarJson("/v1/events/ingest", {
		method: "POST",
		body: JSON.stringify(polarEmailEventsBody(input)),
	});
}
