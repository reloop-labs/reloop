import { authMiddleware } from "@be/workflow/middleware/auth";
import { CustomEventModel } from "@be/workflow/routes/custom-event/custom-event.model";
import { trackEventXCodeSamples } from "@reloop/code-samples/workflow";
import { Elysia } from "elysia";
import { trackCustomEventController } from "./track-custom-event.controllers";

export const trackCustomEventRoute = new Elysia().use(authMiddleware).post(
	"/track",
	async ({ body, organizationId, userId }) => {
		return await trackCustomEventController({
			organizationId,
			userId,
			eventKey: body.event,
			contactId: body.contactId,
			email: body.email,
			firstName: body.firstName,
			lastName: body.lastName,
			properties: body.properties as Record<string, unknown> | undefined,
		});
	},
	{
		auth: true,
		fullAccess: true,
		body: CustomEventModel.trackBody,
		response: {
			200: CustomEventModel.trackResponse,
			400: CustomEventModel.errors.invalidProperties,
			404: CustomEventModel.errors.notFound,
			401: CustomEventModel.errors.unauthorized,
		},
		detail: {
			tags: ["Events"],
			summary: "Track event",
			description:
				"Fires a workflow-only custom event: validates properties and enrolls matching automations. Pass email to create the contact if it does not exist. Not related to outbound webhooks.",
			"x-codeSamples": trackEventXCodeSamples,
		},
	},
);
