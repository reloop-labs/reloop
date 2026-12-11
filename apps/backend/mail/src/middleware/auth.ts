import {
	type AuthContext,
	createAuthPlugin,
	createSessionCacheRedis,
	resolveApiKeyInternalOrSession,
} from "@reloop/auth/middleware";
import { resolveInternalBaseUrl } from "@reloop/auth/middleware/internal-base-url";
import { Elysia } from "elysia";
import { evlog } from "evlog/elysia";
import { resolveDelegatedApiKeyId } from "../lib/delegated-api-key";
import { mailConfig } from "../mail.config";

if (mailConfig.NODE_ENV !== "production") {
	process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
}

const sessionRedis = createSessionCacheRedis(mailConfig.REDIS_URL, 5);

export type MailAuthContext = AuthContext;

export const authMiddleware = new Elysia({ name: "auth-middleware" })
	.use(evlog())
	.use(
		createAuthPlugin({
			baseUrl: mailConfig.BASE_URL,
			redis: sessionRedis,
			ttl: 5,
			internalSecret: mailConfig.RELOOP_INTERNAL_SECRET,
		}),
	)
	.macro({
		auth: {
			async resolve({ status, request: { headers } }) {
				const ctx = await resolveApiKeyInternalOrSession(headers, {
					baseUrl: resolveInternalBaseUrl(mailConfig.BASE_URL),
					redis: sessionRedis,
					ttl: 5,
					internalSecret: mailConfig.RELOOP_INTERNAL_SECRET,
				});
				if (!ctx?.organizationId) {
					return status(401, { message: "Authentication required" });
				}
				// Internal calls made on behalf of an API key carry its id so
				// that key's address scope still applies (403 if it isn't the
				// organization's key).
				const delegatedApiKeyId = await resolveDelegatedApiKeyId({
					headers,
					authType: ctx.authType,
					organizationId: ctx.organizationId,
				});
				return {
					userId: ctx.userId,
					organizationId: ctx.organizationId,
					platformRole: ctx.platformRole,
					authType: ctx.authType,
					...(ctx.apiKeyId ? { apiKeyId: ctx.apiKeyId } : {}),
					...(delegatedApiKeyId ? { delegatedApiKeyId } : {}),
				};
			},
			detail: {
				security: [{ apiKey: [] }],
			},
		},
	});
