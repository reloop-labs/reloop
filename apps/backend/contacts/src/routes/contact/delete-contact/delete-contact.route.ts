import { authMiddleware } from "@be/contacts/middleware/auth";
import { restrictedKeyResponse } from "@be/contacts/middleware/full-access";
import { ContactModel } from "@be/contacts/model/contact.model";
import { auditLogHook } from "@be/contacts/utils/audit-log";
import { deleteContactXCodeSamples } from "@reloop/code-samples/contacts";
import { Elysia, t } from "elysia";
import { deleteContactController } from "./delete-contact.controllers";

export const deleteContactRoute = new Elysia().use(authMiddleware).delete(
	"/:contact_id",
	async ({ params, organizationId }) => {
		return await deleteContactController({
			contactId: params.contact_id,
			organizationId,
		});
	},
	{
		auth: true,
		fullAccess: true,
		params: t.Object({
			contact_id: t.String({
				description: "Unique contact identifier",
				examples: ["cont_123456789"],
			}),
		}),
		response: {
			200: ContactModel.deleteResponse,
			404: ContactModel.contactNotFound,
			403: restrictedKeyResponse,
		},
		detail: {
			tags: ["Contact"],
			summary: "Delete Contact",
			description: "Removes a contact from the organization",
			"x-codeSamples": deleteContactXCodeSamples,
		},
		afterResponse: auditLogHook({
			resourceType: "contact",
			action: "deleted",
			successStatus: 200,
		}),
	},
);
