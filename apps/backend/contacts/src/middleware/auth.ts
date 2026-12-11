import { isRestrictedApiKey } from "@be/contacts/lib/restricted-key";
import { createAuthPlugin } from "@reloop/auth/middleware";
import { Elysia } from "elysia";
import { contactsConfig } from "../contacts.config";
import { fullAccessMacro } from "./full-access";

if (contactsConfig.NODE_ENV !== "production") {
	process.env.NODE_TLS_REJECT_UNAUTHORIZED = "0";
}

export const authMiddleware = new Elysia({ name: "auth-middleware" })
	.use(
		createAuthPlugin({
			baseUrl: contactsConfig.BASE_URL,
			redisUrl: contactsConfig.REDIS_URL,
			ttl: 5,
		}),
	)
	.macro(
		fullAccessMacro((apiKeyId) =>
			isRestrictedApiKey({ authType: "apikey", apiKeyId }),
		),
	);
