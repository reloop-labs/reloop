import "dotenv/config";
import { contactsConfig } from "@be/contacts/contacts.config";
import { exportCleanupCron } from "@be/contacts/cron/export-cleanup.cron";
import { channelRoutes } from "@be/contacts/routes/channel/channel.routes";
import {
	contactRoutes,
	contactRoutesV1,
	legacyContactPaths,
} from "@be/contacts/routes/contact/contact.routes";
import { groupRoutes } from "@be/contacts/routes/group/group.routes";
import { agentCardRoute } from "@be/contacts/routes/landing/agent-card.route";
import { healthRoute } from "@be/contacts/routes/landing/health.route";
import { landingRoute } from "@be/contacts/routes/landing/landing.route";
import { preferencesRoutes } from "@be/contacts/routes/preferences/preferences.route";
import { propertyRoutes } from "@be/contacts/routes/property/property.routes";
import { loader } from "@be/contacts/utils/loader";
import { opentelemetry } from "@elysia/opentelemetry";
import { openapi } from "@elysiajs/openapi";
import { serverTiming } from "@elysiajs/server-timing";
import {
	apiErrorsPlugin,
	apiRateLimitPlugin,
	idempotencyPlugin,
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
	env: { service: "contacts" },
	drain: contactsConfig.OTEL_EXPORTER_OTLP_ENDPOINT
		? createOTLPDrain({
				endpoint: contactsConfig.OTEL_EXPORTER_OTLP_ENDPOINT,
				headers: parseOtlpHeaders(contactsConfig.OTEL_EXPORTER_OTLP_HEADERS),
			})
		: undefined,
});

// L-1: Refuse to start in production with a known-public default secret.
// Anyone with access to this source code can forge preference tokens if
// PREFERENCES_SECRET is not changed.
if (
	contactsConfig.NODE_ENV === "production" &&
	contactsConfig.PREFERENCES_SECRET ===
		"reloop-preferences-secret-key-change-in-prod"
) {
	throw new Error(
		"FATAL: PREFERENCES_SECRET must be set to a strong random value in production. " +
			"Set the PREFERENCES_SECRET environment variable before starting the service.",
	);
}

const port = contactsConfig.port;
const contactsService = new Elysia({
	prefix: "/api/contacts",
	name: "Contacts Service",
})
	.use(secureHeadersPlugin({ profile: "api" }))
	.use(apiRateLimitPlugin({ redisUrl: contactsConfig.REDIS_URL }))
	.use(idempotencyPlugin({ redisUrl: contactsConfig.REDIS_URL }))
	.use(requireUserAgentPlugin())
	.use(opentelemetry())
	.use(
		openapi({
			exclude: { paths: legacyContactPaths },
			documentation: {
				info: {
					title: "Contacts Service",
					version: "1.0.0",
				},
				components: {
					securitySchemes: {
						apiKey: {
							type: "apiKey",
							name: "x-api-key",
							in: "header",
						},
					},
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
	.use(contactRoutes)
	.use(contactRoutesV1)
	.use(propertyRoutes)
	.use(channelRoutes)
	.use(groupRoutes)
	.use(preferencesRoutes)
	.use(exportCleanupCron)
	.onStart(async () => {
		await loader();
	})
	.listen(port, () => {
		log.info(
			"Contacts Service",
			`Running on:\n  - Local: http://localhost:${port}/api/contacts\n  - Base:  ${contactsConfig.BASE_URL}/api/contacts`,
		);
	});

export type ContactsService = typeof contactsService;
