import { ErrorResponseSchema } from "@reloop/domain/error/domain.error-response";
import { assertInternalSecret } from "@reloop/domain/lib/internal-secret";
import { authMiddleware } from "@reloop/domain/middleware/auth";
import { Elysia, t } from "elysia";
import { getDkimKeyController } from "./dkim-key.controllers";

/**
 * Built by a factory so tests can swap in an auth plugin backed by an
 * in-memory cache and a stub controller; production uses `dkimKeyRoute`.
 */
export const createDkimKeyRoute = ({
	auth = authMiddleware,
	getDkimKey = getDkimKeyController,
}: {
	auth?: typeof authMiddleware;
	getDkimKey?: typeof getDkimKeyController;
} = {}) =>
	new Elysia().use(auth).post(
		"/dkim-key",
		async ({ body, headers, organizationId }) => {
			// This returns the domain's DKIM *private* key. An org API key, OAuth
			// token or session alone must never get it: a leaked or domain-scoped
			// key could export every domain's signing key and keep spoofing after
			// revocation (keys don't rotate). Only KumoMTA holds the secret.
			// `authKeyInternal` still names the org: from the internal headers
			// (mail-service injects) or from the customer's API key that KumoMTA
			// forwards next to the secret (customer SMTP AUTH).
			assertInternalSecret(headers["x-internal-secret"]);
			const { domainName, recipients, bindableIps } = body;
			return await getDkimKey({
				domainName,
				organizationId,
				recipients,
				bindableIps: bindableIps?.split(",").filter(Boolean),
			});
		},
		{
			authKeyInternal: true,
			response: {
				200: t.Object({
					selector: t.Union([t.String(), t.Null()]),
					privateKey: t.Union([t.String(), t.Null()]),
					smtpProviderId: t.Union([t.String(), t.Null()]),
					egress: t.Object({
						pool: t.Union([t.Literal("dedicated"), t.Literal("shared")]),
						address: t.Union([t.String(), t.Null()]),
						hostname: t.Union([t.String(), t.Null()]),
					}),
				}),
				401: ErrorResponseSchema,
				404: ErrorResponseSchema,
				500: ErrorResponseSchema,
			},
			body: t.Object({
				domainName: t.String(),
				/** Envelope recipients; picks the sending IP and its warmup budget. */
				recipients: t.Optional(t.Array(t.String(), { maxItems: 1000 })),
				/**
				 * Comma-separated public IPs KumoMTA can send from. A string because
				 * Lua encodes an empty list as `{}`, which would fail validation.
				 */
				bindableIps: t.Optional(t.String()),
			}),
			detail: {
				summary: "Get DKIM Key",
				description:
					"Internal endpoint for KumoMTA to fetch the DKIM private key and selector for a given domain, used to sign outgoing emails. Also resolves the organization's sending IP (dedicated or shared). Requires the internal secret; an API key alone is refused.",
				hide: true,
			},
		},
	);

export const dkimKeyRoute = createDkimKeyRoute();
