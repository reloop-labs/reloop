import { clientIp } from "@reloop/auth/middleware";
import { Elysia, t } from "elysia";
import { oneClickUnsubscribeController } from "./one-click.controllers";

export const oneClickUnsubscribeRoute = new Elysia().post(
	"/one-click/:token",
	async ({ params, request, server }) => {
		return await oneClickUnsubscribeController({
			token: params.token,
			ip: clientIp(request.headers, server?.requestIP(request)?.address),
		});
	},
	{
		// No per-IP limit on valid tokens: Gmail and Yahoo send bursts from
		// shared IPs. The controller bounds work per contact instead and
		// limits only unverifiable tokens per IP (see one-click.limits.ts).
		params: t.Object({
			// RFC 8058: providers POST to the List-Unsubscribe URL itself, so the
			// token must live in the path (unlike the interactive endpoints that
			// keep it in the POST body per H-2).
			token: t.String({ description: "Signed preference token" }),
		}),
		detail: {
			tags: ["Preferences"],
			summary: "One-click unsubscribe (RFC 8058)",
			description:
				"Unsubscribe a contact from the main list and all channels via the List-Unsubscribe POST. No auth required — token is self-contained.",
			hide: true,
		},
	},
);
