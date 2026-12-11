import { authMiddleware } from "@be/contacts/middleware/auth";
import { restrictedKeyResponse } from "@be/contacts/middleware/full-access";
import { rateLimitPlugin } from "@be/contacts/middleware/rate-limit";
import { GroupModel } from "@be/contacts/model/group.model";
import { updateGroupController } from "@be/contacts/routes/group/update-group/update-group.controllers";
import { auditLogHook } from "@be/contacts/utils/audit-log";
import { updateGroupXCodeSamples } from "@reloop/code-samples/contacts";
import { Elysia, t } from "elysia";

export const updateGroupRoute = new Elysia()
	.use(authMiddleware)
	.use(
		rateLimitPlugin({ max: 30, windowSeconds: 60, namespace: "update-group" }),
	)
	.patch(
		"/:group_id",
		async ({ params, body, organizationId }) => {
			return await updateGroupController({
				organizationId,
				group_id: params.group_id,
				name: body.name,
			});
		},
		{
			auth: true,
			fullAccess: true,
			rateLimit: true,
			params: t.Object({
				group_id: t.String(),
			}),
			body: GroupModel.updateGroupBody,
			response: {
				200: GroupModel.groupResponse,
				404: GroupModel.groupNotFound,
				409: GroupModel.groupAlreadyExists,
				403: restrictedKeyResponse,
			},
			detail: {
				tags: ["Groups"],
				summary: "Update Group",
				description: "Updates group name based on group id",
				"x-codeSamples": updateGroupXCodeSamples,
			},
			afterResponse: auditLogHook({
				resourceType: "group",
				action: "updated",
				successStatus: 200,
			}),
		},
	);
