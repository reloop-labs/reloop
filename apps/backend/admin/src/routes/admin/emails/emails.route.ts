import { authMiddleware } from "@reloop/admin/middleware/auth-middleware";
import { AdminModel } from "@reloop/admin/model/admin.model";
import { Elysia, t } from "elysia";
import {
	downloadEmailAttachmentController,
	getEmailController,
	listEmailsController,
} from "./emails.controllers";

export const emailsRoute = new Elysia()
	.use(authMiddleware)
	.get(
		"/emails",
		async ({ query }) =>
			listEmailsController({
				limit: query.limit,
				offset: query.offset,
				q: query.q,
				status: query.status,
				organizationId: query.organizationId,
				userId: query.userId,
			}),
		{
			authAdmin: true,
			query: t.Object({
				limit: t.Optional(t.Numeric({ default: 50, minimum: 1, maximum: 200 })),
				offset: t.Optional(t.Numeric({ default: 0, minimum: 0 })),
				q: t.Optional(t.String()),
				status: t.Optional(t.String()),
				organizationId: t.Optional(t.String()),
				userId: t.Optional(t.String()),
			}),
			response: {
				200: AdminModel.emailsResponse,
				401: AdminModel.unauthorized,
			},
			detail: {
				tags: ["Admin"],
				summary: "List email logs across organizations",
			},
		},
	)
	.get(
		"/emails/:emailId",
		async ({ params: { emailId }, userId }) =>
			getEmailController(emailId, userId),
		{
			authAdmin: true,
			params: t.Object({
				emailId: t.String(),
			}),
			response: {
				200: AdminModel.emailDetail,
				401: AdminModel.unauthorized,
			},
			detail: {
				tags: ["Admin"],
				summary: "Get single email detail with events",
			},
		},
	)
	.get(
		"/emails/:emailId/attachments/:attachmentId/download",
		async ({ params: { emailId, attachmentId }, set, userId }) => {
			const { bytes, filename, contentType } =
				await downloadEmailAttachmentController(emailId, attachmentId, userId);
			set.headers["content-type"] = contentType;
			set.headers["content-length"] = String(bytes.byteLength);
			set.headers["content-disposition"] = `attachment; filename="${filename}"`;
			// Customer content: never keep a copy in a browser or proxy cache.
			set.headers["cache-control"] = "no-store";
			set.headers["x-content-type-options"] = "nosniff";
			return bytes;
		},
		{
			authAdmin: true,
			params: t.Object({
				emailId: t.String(),
				attachmentId: t.String(),
			}),
			detail: {
				tags: ["Admin"],
				summary: "Download an email attachment",
				description:
					"Reconstruct a single attachment's bytes from the stored raw MIME and return them as a file download.",
			},
		},
	);
