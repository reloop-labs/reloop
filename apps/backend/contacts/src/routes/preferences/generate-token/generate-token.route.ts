import { authMiddleware } from "@be/contacts/middleware/auth";
import { restrictedKeyResponse } from "@be/contacts/middleware/full-access";
import { rateLimitPlugin } from "@be/contacts/middleware/rate-limit";
import { Elysia, t } from "elysia";
import { generatePreferenceTokenController } from "./generate-token.controllers";

export const generateTokenRoute = new Elysia()
	.use(authMiddleware)
	.use(
		rateLimitPlugin({
			max: 30,
			windowSeconds: 60,
			namespace: "generate-pref-token",
		}),
	)
	.get(
		"/generate",
		async ({ query, organizationId }) => {
			return await generatePreferenceTokenController({
				organizationId,
				contactId: query.contactId,
				email: query.email,
			});
		},
		{
			auth: true,
			// A token unlocks the contact's preferences, and the lookup reveals
			// whether an address is in the audience: no domain-scoped keys.
			fullAccess: true,
			rateLimit: true,
			query: t.Object({
				contactId: t.Optional(t.String({ description: "Contact ID" })),
				email: t.Optional(t.String({ description: "Contact email" })),
			}),
			response: { 403: restrictedKeyResponse },
			detail: {
				tags: ["Preferences"],
				summary: "Generate preference token",
				description:
					"Generate a signed preference management token for a contact. Embed the returned URL in email footers.",
				hide: true,
			},
		},
	);
