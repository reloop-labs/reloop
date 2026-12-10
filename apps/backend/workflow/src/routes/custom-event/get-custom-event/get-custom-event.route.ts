import { authMiddleware } from "@be/workflow/middleware/auth";
import { CustomEventModel } from "@be/workflow/routes/custom-event/custom-event.model";
import { getEventXCodeSamples } from "@reloop/code-samples/workflow";
import { Elysia, t } from "elysia";
import { getCustomEventController } from "./get-custom-event.controllers";

export const getCustomEventRoute = new Elysia().use(authMiddleware).get(
	"/:event_id",
	async ({ params: { event_id }, organizationId }) => {
		return await getCustomEventController({
			organizationId,
			eventIdOrKey: event_id,
		});
	},
	{
		auth: true,
		fullAccess: true,
		params: t.Object({
			event_id: t.String({ minLength: 1 }),
		}),
		response: {
			200: CustomEventModel.eventResponse,
			404: CustomEventModel.errors.notFound,
			401: CustomEventModel.errors.unauthorized,
		},
		detail: {
			tags: ["Events"],
			summary: "Get event",
			description: "Retrieves an event by ID or key, including properties",
			"x-codeSamples": getEventXCodeSamples,
		},
	},
);
