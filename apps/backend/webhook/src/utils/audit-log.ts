import { clientIp } from "@reloop/auth/middleware/client-ip";
import { BusEvent, bus } from "@reloop/bus";

/** The part of Elysia's `server` that knows the socket peer. */
type PeerServer = {
	requestIP(request: Request): { address: string } | null;
};

const REDACTED = "[redacted]";
/** Values that must never leave this service in an audit event. */
const SECRET_KEYS = new Set(["secret", "rawBody", "signature"]);
/** Header maps: keep the names (useful in the log), drop the values (auth tokens). */
const HEADER_MAP_KEYS = new Set(["customHeaders", "headers", "requestHeaders"]);

/**
 * Copy of an audit payload with signing secrets and header values removed.
 * Audit events go over NATS to the logs service and are shown to every org
 * member, so they must not carry the webhook secret or customers' custom
 * auth headers (e.g. `X-Shopify-Access-Token`).
 */
export function redactAuditPayload(value: unknown, depth = 0): unknown {
	if (depth > 6 || value === null || typeof value !== "object") return value;
	if (Array.isArray(value)) {
		return value.map((item) => redactAuditPayload(item, depth + 1));
	}
	const out: Record<string, unknown> = {};
	for (const [key, item] of Object.entries(value)) {
		if (SECRET_KEYS.has(key)) {
			out[key] = REDACTED;
		} else if (
			HEADER_MAP_KEYS.has(key) &&
			item !== null &&
			typeof item === "object" &&
			!Array.isArray(item)
		) {
			out[key] = Object.fromEntries(
				Object.keys(item).map((name) => [name, REDACTED]),
			);
		} else {
			out[key] = redactAuditPayload(item, depth + 1);
		}
	}
	return out;
}

interface AuditLogHookOptions {
	resourceType: "webhook";
	action: string;
	successStatus?: number;
}

export function auditLogHook(opts: AuditLogHookOptions) {
	const successStatus = opts.successStatus ?? 200;
	const action = opts.action;
	const resourceType = opts.resourceType;

	return async ({
		response,
		set,
		request,
		server,
		organizationId,
		activeOrganizationId,
		userId,
		traceId,
		body,
		apiKeyId,
		authType,
	}: {
		response: unknown;
		set: { status?: number | string };
		request: Request;
		/** Elysia's server, for the socket peer when no proxy header is set. */
		server?: PeerServer | null;
		organizationId?: string;
		activeOrganizationId?: string;
		userId?: string;
		traceId?: string;
		body?: unknown;
		apiKeyId?: string;
		authType?: string;
	}) => {
		const status = set.status ?? 200;
		const userAgent = request.headers.get("user-agent") ?? undefined;
		const ipAddress = clientIp(
			request.headers,
			server?.requestIP(request)?.address,
		);

		const finalOrganizationId = organizationId ?? activeOrganizationId;

		// Capture request body
		let requestBody: Record<string, unknown> | null = null;
		try {
			if (body && typeof body === "object") {
				requestBody = redactAuditPayload(body) as Record<string, unknown>;
			}
		} catch {
			// Silently ignore body capture failures
		}

		let level: "info" | "warn" | "error" = "info";
		let event = `${resourceType}.${action}`;
		let metadata: Record<string, unknown> = {};
		let resourceId: string | undefined;

		const isSuccess =
			status === successStatus ||
			(Number(status) >= 200 && Number(status) < 300);

		if (isSuccess) {
			level = "info";
			const result = response as { id?: string; name?: string } | undefined;
			if (result && typeof result === "object" && result !== null) {
				if ("id" in result) {
					resourceId = result.id;
				}
				metadata = redactAuditPayload(result) as Record<string, unknown>;
			} else {
				metadata = {
					status,
				};
			}
		} else if (status === 429) {
			level = "warn";
			event = `${resourceType}.${action}_rate_limited`;
			metadata = {
				message: `Rate limit exceeded during ${resourceType} ${action}`,
			};
		} else {
			level = "error";
			event = `${resourceType}.${action}_failed`;
			const errResponse = response as
				| { message?: string; why?: unknown; fix?: unknown; link?: unknown }
				| null
				| undefined;
			const errObj =
				errResponse && typeof errResponse === "object" ? errResponse : null;
			// Keep the API's own why/fix so the dashboard can explain the failure.
			metadata = {
				error:
					errObj && "message" in errObj
						? errObj.message
						: response == null
							? undefined
							: String(response),
				...(typeof errObj?.why === "string" ? { why: errObj.why } : {}),
				...(typeof errObj?.fix === "string" ? { fix: errObj.fix } : {}),
				...(typeof errObj?.link === "string" ? { link: errObj.link } : {}),
			};
		}

		// Try to parse resourceId from URL parameter if not in response body
		if (!resourceId) {
			const idMatch = request.url.match(/\/wh_[a-zA-Z0-9]+/);
			if (idMatch) {
				resourceId = idMatch[0].replace("/", "");
			}
		}

		const isApiKey =
			authType === "apiKey" || authType === "apikey" || !!apiKeyId;
		const actorType = isApiKey ? "api_key" : "user";
		const actorId = isApiKey ? apiKeyId : userId;

		bus
			.publish(BusEvent.LOG_CREATED, {
				event,
				level,
				trace_id: traceId,
				actor_type: actorType,
				actor_id: actorId,
				organization_id: finalOrganizationId,
				user_id: userId,
				resource_type: resourceType,
				resource_id: resourceId,
				service: "webhook",
				action,
				ip_address: ipAddress,
				user_agent: userAgent,
				environment:
					process.env.NODE_ENV === "production" ? "production" : "development",
				metadata,
				requestDetails: {
					endpoint: request.url,
					method: request.method,
					userAgent,
					ipAddress,
					statusCode: Number(status),
					requestBody,
				},
			})
			.catch(console.error);
	};
}
