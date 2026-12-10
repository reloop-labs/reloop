import "dotenv/config";
import { opentelemetry } from "@elysia/opentelemetry";
import cors from "@elysiajs/cors";
import { openapi } from "@elysiajs/openapi";
import { serverTiming } from "@elysiajs/server-timing";
import { adminConfig } from "@reloop/admin/admin.config";
import { isTrustedOrigin } from "@reloop/admin/lib/request-origin";
import {
	adminAllowedOrigins,
	originGuard,
} from "@reloop/admin/middleware/origin-guard";
import { adminRoutes } from "@reloop/admin/routes/admin/admin.routes";
import {
	SUPPORT_WS_MAX_PAYLOAD_BYTES,
	SUPPORT_WS_TRANSPORT_IDLE_SECONDS,
} from "@reloop/admin/routes/admin/support/support.ws-guard";
import { agentCardRoute } from "@reloop/admin/routes/landing/agent-card.route";
import { healthRoute } from "@reloop/admin/routes/landing/health.route";
import { landingRoute } from "@reloop/admin/routes/landing/landing.route";
import { startupApplicationPublicRoute } from "@reloop/admin/routes/landing/startup-application.route";
import { loader } from "@reloop/admin/utils/loader";
import {
	apiErrorsPlugin,
	apiRateLimitPlugin,
	requireUserAgentPlugin,
	secureHeadersPlugin,
} from "@reloop/auth/middleware";
import { Elysia } from "elysia";
import { initLogger, log } from "evlog";
import { evlog } from "evlog/elysia";
import { createOTLPDrain } from "evlog/otlp";

const parseOtlpHeaders = (
	headersStr?: string,
): Record<string, string> | undefined => {
	if (!headersStr) return undefined;
	const headers: Record<string, string> = {};
	const decoded = decodeURIComponent(headersStr);
	for (const pair of decoded.split(",")) {
		const eqIndex = pair.indexOf("=");
		if (eqIndex > 0) {
			const key = pair.slice(0, eqIndex).trim();
			const value = pair.slice(eqIndex + 1).trim();
			if (key && value) headers[key] = value;
		}
	}
	return Object.keys(headers).length > 0 ? headers : undefined;
};

initLogger({
	env: { service: "admin" },
	drain: adminConfig.OTEL_EXPORTER_OTLP_ENDPOINT
		? createOTLPDrain({
				endpoint: adminConfig.OTEL_EXPORTER_OTLP_ENDPOINT,
				headers: parseOtlpHeaders(adminConfig.OTEL_EXPORTER_OTLP_HEADERS),
			})
		: undefined,
});

const port = adminConfig.port;

const app = new Elysia({
	prefix: "/api/admin",
	name: "Admin Service",
	// Bun-level limits for the support socket (the only WebSocket here):
	// frames above the cap are refused before parsing, and a peer that stops
	// answering pings is dropped.
	websocket: {
		maxPayloadLength: SUPPORT_WS_MAX_PAYLOAD_BYTES,
		idleTimeout: SUPPORT_WS_TRANSPORT_IDLE_SECONDS,
	},
})
	.use(secureHeadersPlugin({ profile: "api" }))
	.use(apiRateLimitPlugin({ redisUrl: adminConfig.REDIS_URL }))
	.use(requireUserAgentPlugin())
	.use(opentelemetry())
	// Credentialed CORS only for our own front ends; never reflect any origin.
	.use(
		cors({
			origin: (request: Request) =>
				isTrustedOrigin(
					request.headers.get("origin"),
					request.headers.get("host"),
					adminAllowedOrigins,
				),
			credentials: true,
		}),
	)
	.use(originGuard())
	.use(
		openapi({
			documentation: {
				info: {
					title: "Admin Service",
					version: "1.0.0",
				},
			},
		}),
	)
	.use(evlog({ exclude: ["/", "/api/*", "/api/*/", "**/health"] }))
	.use(serverTiming())
	.use(apiErrorsPlugin())
	.use(landingRoute)
	.use(healthRoute)
	.use(agentCardRoute)
	.use(startupApplicationPublicRoute)
	.use(adminRoutes)
	.onStart(async () => {
		await loader();
	})
	.listen(port, () => {
		log.info(
			"Admin Service",
			`Running on:\n  - Local: http://localhost:${port}/api/admin\n  - Base:  ${adminConfig.BASE_URL}/api/admin`,
		);
	});

export type App = typeof app;
