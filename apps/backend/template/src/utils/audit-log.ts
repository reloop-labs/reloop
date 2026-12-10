import { clientIp } from "@reloop/auth/middleware/client-ip";
import { BusEvent, bus } from "@reloop/bus";

/** The part of Elysia's `server` that knows the socket peer. */
type PeerServer = {
	requestIP(request: Request): { address: string } | null;
};

interface AuditLogHookOptions {
	resourceType: "template" | "template_version";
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
				| { id?: string; name?: string; roomName?: string }
				| undefined;
			if (result && typeof result === "object" && result !== null) {
				if ("id" in result) {
					resourceId = result.id;
				} else if ("roomName" in result) {
					resourceId = result.roomName;
				}
				metadata = { ...result };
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

		// Fallback: extract resourceId from URL if not found in response body
		if (!resourceId) {
			const idMatch = request.url.match(/\/(tplv?|ver)_[a-zA-Z0-9]+/);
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
				service: "template",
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
