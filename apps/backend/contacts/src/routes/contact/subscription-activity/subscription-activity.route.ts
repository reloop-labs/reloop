import { authMiddleware } from "@be/contacts/middleware/auth";
import { restrictedKeyResponse } from "@be/contacts/middleware/full-access";
import { ContactModel } from "@be/contacts/model/contact.model";
import { Elysia, t } from "elysia";
import { subscriptionActivityController } from "./subscription-activity.controllers";

export const subscriptionActivityRoute = new Elysia().use(authMiddleware).get(
	"/stats/subscription-activity",
	async ({ organizationId, query }) => {
		return await subscriptionActivityController({
			organizationId: organizationId as string,
			days: query.days,
		});
	},
	{
		auth: true,
		fullAccess: true,
		query: t.Object({
			days: t.Optional(
				t.Numeric({
					minimum: 1,
					maximum: 365,
					default: 7,
					description: "Number of UTC days to include (1–365)",
				}),
			),
		}),
		response: {
			200: ContactModel.subscriptionActivityResponse,
			403: restrictedKeyResponse,
		},
		detail: {
			tags: ["Contact"],
			summary: "Subscription activity",
			description:
				"Daily new subscribed contacts and unsubscribed updates over a recent window (UTC).",
		},
	},
);
