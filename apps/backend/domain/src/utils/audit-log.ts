import { clientIp } from "@reloop/auth/middleware/client-ip";
import { BusEvent, bus } from "@reloop/bus";

/** The part of Elysia's `server` that knows the socket peer. */
type PeerServer = {
	requestIP(request: Request): { address: string } | null;
};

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
				requestBody = body as Record<string, unknown>;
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
				metadata = {
					...result,
				};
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
