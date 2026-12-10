import { clientIp } from "@reloop/auth/middleware/client-ip";
import { BusEvent, bus } from "@reloop/bus";

/** The part of Elysia's `server` that knows the socket peer. */
type PeerServer = {
	requestIP(request: Request): { address: string } | null;
};

export const REDACTED = "[redacted]";

/**
 * Field names whose values never go into an audit log, compared without
 * case, `-` or `_`. Audit logs are readable by every org member; the hook
 * gets the handler's raw return value (before the response schema strips
 * fields), which for domain routes includes `dnsRecords[].privateKey`, the
 * DKIM signing key. SMTP provider bodies carry relay passwords.
 */
const SECRET_FIELDS = new Set([
	"privatekey",
	"password",
	"passwordenc",
	"secret",
	"apikey",
	"xapikey",
	"token",
	"authorization",
	"cookie",
]);

function isSecretField(name: string): boolean {
	return SECRET_FIELDS.has(name.replace(/[-_]/g, "").toLowerCase());
}

/**
 * A copy of `value` with secret-named fields replaced at any depth. Dates
 * and other non-plain objects pass through unchanged.
 */
export function redactSecrets<T>(value: T, depth = 0): T {
	// Bounded so a cyclic or absurdly deep value cannot hang the hook.
	if (depth > 20 || value === null || typeof value !== "object") return value;
	if (Array.isArray(value)) {
		return value.map((item) => redactSecrets(item, depth + 1)) as T;
	}
	const proto = Object.getPrototypeOf(value);
	if (proto !== Object.prototype && proto !== null) return value;
	const out: Record<string, unknown> = {};
	for (const [key, inner] of Object.entries(value)) {
		out[key] =
			isSecretField(key) && inner != null
				? REDACTED
				: redactSecrets(inner, depth + 1);
	}
	return out as T;
}

interface AuditLogHookOptions {
	action: string;
	successStatus?: number;
	resourceType?: string;
	method?: string;
	endpoint?: string;
}

export function auditLogHook(opts: AuditLogHookOptions) {
	const successStatus = opts.successStatus ?? 200;
	const action = opts.action;
	const resourceType = opts.resourceType ?? "domain";

	return async ({
		response,
		set,
		request,
		server,
		organizationId,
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

		// Capture request body
		let requestBody: Record<string, unknown> | null = null;
		try {
			if (body && typeof body === "object") {
				requestBody = redactSecrets(body as Record<string, unknown>);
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
			const result = response as
				| { id?: string; name?: string; domain?: { id?: string } }
				| undefined;
			if (result && typeof result === "object" && result !== null) {
				if ("id" in result) {
					resourceId = result.id;
				} else if (result.domain && "id" in result.domain) {
					resourceId = result.domain.id;
				}
				metadata = redactSecrets({ ...result } as Record<string, unknown>);
				if (resourceId && resourceType === "email") {
					metadata.email_log_id = resourceId;
				}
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
			const idMatch = request.url.match(/\/domain_[a-zA-Z0-9]+/);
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
				organization_id: organizationId,
				user_id: userId,
				resource_type: resourceType,
				resource_id: resourceId,
				service: "domain",
				action,
				ip_address: ipAddress,
				user_agent: userAgent,
				environment:
					process.env.NODE_ENV === "production" ? "production" : "development",
				metadata,
				requestDetails: {
					endpoint: opts.endpoint ?? request.url,
					method: opts.method ?? request.method,
					userAgent,
					ipAddress,
					statusCode: Number(status),
					requestBody,
				},
			})
			.catch(console.error);
	};
}
