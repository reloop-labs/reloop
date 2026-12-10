import { ErrorResponseSchema } from "@be/campaigns/error/campaign.error";
import { authMiddleware } from "@be/campaigns/middleware/auth";
import {
	campaignClickedLinkSchema,
	campaignListQuery,
	campaignRecipientSchema,
	campaignResponseSchema,
	createCampaignBody,
	scheduleBody,
	testSendBody,
	updateCampaignBody,
} from "@be/campaigns/model/campaign.model";
import { auditLogHook } from "@be/campaigns/utils/audit-log";
import { cursorPageFields, cursorQuery } from "@reloop/auth/middleware";
import { Elysia, t } from "elysia";
import {
	cancelCampaignController,
	createCampaignController,
	deleteCampaignController,
	duplicateCampaignController,
	getCampaignController,
	listCampaignsController,
	listRecipientsController,
	resumeCampaignController,
	scheduleCampaignController,
	sendCampaignController,
	testCampaignController,
	unscheduleCampaignController,
	updateCampaignController,
} from "./campaign.controllers";

const errorResponses = {
	400: ErrorResponseSchema,
	401: ErrorResponseSchema,
	403: ErrorResponseSchema,
	404: ErrorResponseSchema,
	409: ErrorResponseSchema,
	500: ErrorResponseSchema,
};

export const campaignRoutes = new Elysia({
	prefix: "/v1",
	name: "CampaignRoutes",
})
	.use(authMiddleware)
	.post(
		"/create",
		async ({ body, userId, organizationId, apiKeyId }) => {
			return await createCampaignController({
				apiKeyId,
				organizationId,
				userId,
				body,
			});
		},
		{
			auth: true,
			body: createCampaignBody,
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: {
				tags: ["Campaigns"],
				summary: "Create a campaign",
				description:
					"Creates a draft broadcast campaign. Pass sendImmediately or scheduledAt to start delivery.",
			},
			afterResponse: auditLogHook({
				resourceType: "campaign",
				action: "created",
			}),
		},
	)
	.get(
		"/list",
		async ({ query, organizationId, apiKeyId }) => {
			return await listCampaignsController({
				apiKeyId,
				organizationId,
				page: query.page,
				limit: query.limit,
				search: query.search,
				status: query.status,
				cursor: query.cursor,
			});
		},
		{
			auth: true,
			query: campaignListQuery,
			response: {
				200: t.Object({
					campaigns: t.Array(campaignResponseSchema),
					total: t.Number(),
					page: t.Number(),
					limit: t.Number(),
					...cursorPageFields,
				}),
				...errorResponses,
			},
			detail: {
				tags: ["Campaigns"],
				summary: "List campaigns",
			},
		},
	)
	.get(
		"/:id",
		async ({ params, organizationId, apiKeyId }) => {
			return await getCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Get a campaign" },
		},
	)
	.patch(
		"/:id",
		async ({ params, body, organizationId, apiKeyId }) => {
			return await updateCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
				body,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			body: updateCampaignBody,
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Update a draft campaign" },
			afterResponse: auditLogHook({
				resourceType: "campaign",
				action: "updated",
			}),
		},
	)
	.post(
		"/:id/send",
		async ({ params, organizationId, apiKeyId }) => {
			return await sendCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Send a campaign now" },
			afterResponse: auditLogHook({
				resourceType: "campaign",
				action: "sent",
			}),
		},
	)
	.post(
		"/:id/resume",
		async ({ params, organizationId, apiKeyId }) => {
			return await resumeCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: {
				tags: ["Campaigns"],
				summary: "Resume a sending campaign",
				description:
					"Restarts delivery for a campaign that is sending but has stalled, for example after it ran out of credits or hit the daily limit. Only recipients that have not been sent yet are delivered, so nobody receives the campaign twice. Does nothing if a send is already queued.",
			},
			afterResponse: auditLogHook({
				resourceType: "campaign",
				action: "resumed",
			}),
		},
	)
	.post(
		"/:id/schedule",
		async ({ params, body, organizationId, apiKeyId }) => {
			return await scheduleCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
				scheduledAt: body.scheduledAt,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			body: scheduleBody,
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Schedule a campaign" },
		},
	)
	.post(
		"/:id/unschedule",
		async ({ params, organizationId, apiKeyId }) => {
			return await unscheduleCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: {
				tags: ["Campaigns"],
				summary: "Unschedule a campaign",
				description:
					"Moves a scheduled campaign back to draft and removes its pending send, keeping all content. Schedule it again or send it later. To stop a campaign that is already sending, use cancel.",
			},
		},
	)
	.post(
		"/:id/cancel",
		async ({ params, organizationId, apiKeyId }) => {
			return await cancelCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Cancel a campaign" },
		},
	)
	.post(
		"/:id/duplicate",
		async ({ params, organizationId, userId, apiKeyId }) => {
			return await duplicateCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
				userId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: { 200: campaignResponseSchema, ...errorResponses },
			detail: { tags: ["Campaigns"], summary: "Duplicate a campaign" },
		},
	)
	.delete(
		"/:id",
		async ({ params, organizationId, apiKeyId }) => {
			return await deleteCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			response: {
				200: t.Object({ success: t.Boolean(), id: t.Optional(t.String()) }),
				...errorResponses,
			},
			detail: {
				tags: ["Campaigns"],
				summary: "Delete a draft or cancelled campaign",
			},
			afterResponse: auditLogHook({
				resourceType: "campaign",
				action: "deleted",
			}),
		},
	)
	.post(
		"/:id/test",
		async ({ params, body, organizationId, apiKeyId }) => {
			return await testCampaignController({
				apiKeyId,
				id: params.id,
				organizationId,
				to: body.to,
				variables: body.variables,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			body: testSendBody,
			response: {
				200: t.Object({ success: t.Boolean() }),
				...errorResponses,
			},
			detail: {
				tags: ["Campaigns"],
				summary: "Send a test email for a campaign",
			},
		},
	)
	.get(
		"/:id/recipients",
		async ({ params, query, organizationId, apiKeyId }) => {
			return await listRecipientsController({
				apiKeyId,
				id: params.id,
				organizationId,
				page: query.page ? Number(query.page) : undefined,
				limit: query.limit ? Number(query.limit) : undefined,
				status: query.status,
				category: query.category,
				search: query.search,
				cursor: query.cursor,
			});
		},
		{
			auth: true,
			params: t.Object({ id: t.String() }),
			query: t.Object({
				...cursorQuery,
				page: t.Optional(t.Numeric()),
				limit: t.Optional(t.Numeric()),
				status: t.Optional(
					t.Union([
						t.Literal("pending"),
						t.Literal("sending"),
						t.Literal("sent"),
						t.Literal("skipped"),
						t.Literal("failed"),
					]),
				),
				category: t.Optional(
					t.Union([
						t.Literal("unsubscribed"),
						t.Literal("bounced"),
						t.Literal("suppressed"),
						t.Literal("complained"),
						t.Literal("clicked"),
						t.Literal("all"),
					]),
				),
				search: t.Optional(t.String()),
			}),
			response: {
				200: t.Object({
					recipients: t.Array(campaignRecipientSchema),
					links: t.Optional(t.Array(campaignClickedLinkSchema)),
					total: t.Number(),
					page: t.Number(),
					limit: t.Number(),
					...cursorPageFields,
					counts: t.Optional(
						t.Object({
							unsubscribed: t.Number(),
							bounced: t.Number(),
							suppressed: t.Number(),
							complained: t.Number(),
							clicked: t.Number(),
							clickedTotal: t.Number(),
							all: t.Number(),
						}),
					),
				}),
				...errorResponses,
			},
			detail: { tags: ["Campaigns"], summary: "List campaign recipients" },
		},
	);
