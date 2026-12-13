import { listSharedSendingIps } from "@reloop/db";
import { ErrorResponseSchema } from "@reloop/domain/error/domain.error-response";
import { assertInternalSecret } from "@reloop/domain/lib/internal-secret";
import { Elysia, t } from "elysia";

/** Built by a factory so tests can stub the database lookup. */
export const createSharedIpsRoute = ({
	listSharedIps = listSharedSendingIps,
}: {
	listSharedIps?: () => ReturnType<typeof listSharedSendingIps>;
} = {}) =>
	new Elysia().get(
		"/shared-ips",
		async ({ headers }) => {
			assertInternalSecret(headers["x-internal-secret"]);
			return { items: await listSharedIps() };
		},
		{
			response: {
				200: t.Object({
					items: t.Array(
						t.Object({ address: t.String(), hostname: t.String() }),
					),
				}),
				401: ErrorResponseSchema,
				500: ErrorResponseSchema,
			},
			detail: {
				summary: "List shared sending IPs",
				description:
					"Internal endpoint for KumoMTA to fetch the active shared sending IPs that mail without a dedicated IP is spread across.",
				hide: true,
			},
		},
	);

export const sharedIpsRoute = createSharedIpsRoute();
