import { bus } from "@reloop/bus";
import { isReady } from "@reloop/email/utils/readiness";
import { Elysia } from "elysia";

export interface HealthResult {
	httpStatus: 200 | 503;
	body: {
		status: "CONNECTED" | "NOT_READY" | "DISCONNECTED";
		success: boolean;
		responseTime?: string;
		timestamp: string;
	};
}

/**
 * Ready only when every subscriber is registered AND NATS answers a flush.
 * Being up but unsubscribed means mail is silently dropped, so it is a 503.
 * Errors are not echoed: this endpoint is public.
 */
export async function checkHealth(
	ready: () => boolean = isReady,
	ping: () => Promise<unknown> = () => bus.healthCheck(),
): Promise<HealthResult> {
	const timestamp = new Date().toISOString();
	if (!ready()) {
		return {
			httpStatus: 503,
			body: { status: "NOT_READY", success: false, timestamp },
		};
	}
	try {
		const startTime = Date.now();
		await ping();
		return {
			httpStatus: 200,
			body: {
				status: "CONNECTED",
				success: true,
				responseTime: `${Date.now() - startTime}ms`,
				timestamp,
			},
		};
	} catch {
		return {
			httpStatus: 503,
			body: { status: "DISCONNECTED", success: false, timestamp },
		};
	}
}

export const healthRoute = new Elysia().get(
	"/health",
	async ({ set }) => {
		const result = await checkHealth();
		set.status = result.httpStatus;
		return result.body;
	},
	{ detail: { hide: true } },
);
