import { authMiddleware } from "@be/workflow/middleware/auth";
import { CustomEventModel } from "@be/workflow/routes/custom-event/custom-event.model";
import { createEventXCodeSamples } from "@reloop/code-samples/workflow";
import { Elysia } from "elysia";
import { createCustomEventController } from "./create-custom-event.controllers";

export const createCustomEventRoute = new Elysia().use(authMiddleware).post(
	"/",
	async ({ body, organizationId, userId, set }) => {
		const result = await createCustomEventController({
			organizationId,
			userId,
			name: body.name,
			key: body.key,
			description: body.description,
			properties: body.properties,
		});
		set.status = 201;
		return result;
	},
	{
		auth: true,
		fullAccess: true,
		body: CustomEventModel.createBody,
		response: {
			201: CustomEventModel.eventResponse,
			400: CustomEventModel.errors.invalidKey,
			409: CustomEventModel.errors.keyExists,
			401: CustomEventModel.errors.unauthorized,
			500: CustomEventModel.errors.internal,
		},
		detail: {
			tags: ["Events"],
			summary: "Create event",
			description:
				"Creates an org-defined workflow event with optional property schema. Used only as automation triggers — not webhooks.",
			"x-codeSamples": createEventXCodeSamples,
		},
	},
);
