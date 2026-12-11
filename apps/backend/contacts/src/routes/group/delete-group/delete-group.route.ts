import { authMiddleware } from "@be/contacts/middleware/auth";
import { restrictedKeyResponse } from "@be/contacts/middleware/full-access";
import { rateLimitPlugin } from "@be/contacts/middleware/rate-limit";
import { GroupModel } from "@be/contacts/model/group.model";
import { deleteGroupController } from "@be/contacts/routes/group/delete-group/delete-group.controllers";
import { auditLogHook } from "@be/contacts/utils/audit-log";
import { deleteGroupXCodeSamples } from "@reloop/code-samples/contacts";
import { Elysia, t } from "elysia";

export const deleteGroupRoute = new Elysia()
	.use(authMiddleware)
	.use(
		rateLimitPlugin({ max: 30, windowSeconds: 60, namespace: "delete-group" }),
	)
	.delete(
		"/:group_id",
		async ({ params, organizationId }) => {
			return await deleteGroupController({
				organizationId,
				group_id: params.group_id,
			});
		},
		{
			auth: true,
			fullAccess: true,
			rateLimit: true,
			params: t.Object({ group_id: t.String() }),
			response: {
				200: GroupModel.deleteResponse,
				404: GroupModel.groupNotFound,
				403: restrictedKeyResponse,
			},
			detail: {
				tags: ["Groups"],
				summary: "Delete Group",
				description: "Delete group based on group id",
				"x-codeSamples": deleteGroupXCodeSamples,
			},
			afterResponse: auditLogHook({
				resourceType: "group",
				action: "deleted",
				successStatus: 200,
			}),
		},
	);
