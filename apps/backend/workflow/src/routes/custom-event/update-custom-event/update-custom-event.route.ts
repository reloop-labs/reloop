import { authMiddleware } from "@be/workflow/middleware/auth";
import { CustomEventModel } from "@be/workflow/routes/custom-event/custom-event.model";
import { updateEventXCodeSamples } from "@reloop/code-samples/workflow";
import { Elysia, t } from "elysia";
import { updateCustomEventController } from "./update-custom-event.controllers";

export const updateCustomEventRoute = new Elysia().use(authMiddleware).patch(
	"/:event_id",
	async ({ params: { event_id }, body, organizationId }) => {
		return await updateCustomEventController({
			organizationId,
			eventId: event_id,
			name: body.name,
			description: body.description,
			properties: body.properties,
		});
	},
	{
		auth: true,
		fullAccess: true,
		params: t.Object({
			event_id: t.String({ minLength: 1 }),
		}),
		body: CustomEventModel.updateBody,
		response: {
			200: CustomEventModel.eventResponse,
			400: CustomEventModel.errors.invalidProperties,
			404: CustomEventModel.errors.notFound,
			401: CustomEventModel.errors.unauthorized,
			500: CustomEventModel.errors.internal,
		},
		detail: {
			tags: ["Events"],
			summary: "Update event",
			description:
				"Updates name/description and optionally replaces the property schema",
			"x-codeSamples": updateEventXCodeSamples,
		},
	},
);
