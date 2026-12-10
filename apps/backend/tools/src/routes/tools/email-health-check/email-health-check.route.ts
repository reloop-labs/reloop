import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { requestClientIp } from "@be/tools/utils/client-ip";
import { Elysia, t } from "elysia";
import { log } from "evlog";
import { evlog, useLogger } from "evlog/elysia";
import {
	createBatchHealthCheckController,
	pollBatchHealthCheckController,
	singleEmailHealthCheckController,
} from "./email-health-check.controllers";

const singleDetail = {
	tags: ["Tools"],
	summary: "Email health check",
	description:
		"Evaluates syntax, disposable provider presence, role mailbox status, free provider classification, and active DNS MX records. Public and unauthenticated. Nothing is stored.",
};

const batchDetail = {
	tags: ["Tools"],
	summary: "Batch health check",
	description:
		"Accepts an array of email strings or a multipart CSV file (max 1,000 addresses, 512 KB). Returns an async job token to poll. Results, including the submitted addresses, are kept in Redis for 1 hour so they can be polled, then deleted.",
};

const pollDetail = {
	tags: ["Tools"],
	summary: "Poll batch results",
	description:
		"Returns job status (queued, running, done, failed) and complete per-address evaluation results with list health summary once completed.",
};

export const emailHealthCheckRoute = new Elysia()
	.use(evlog())
	.use(rateLimitPlugin)
	.post(
		"/email-health-check",
		async ({ body }) => {
			const result = await singleEmailHealthCheckController(body.email);
			useLogger().set({
				domain: result.domain,
				verdict: result.verdict,
				healthStatus: result.health.status,
			});
			log.info("email-health-check", "Evaluated single address");
			return result;
		},
		{
			body: ToolsModel.emailHealthCheckBody,
			response: {
				200: ToolsModel.emailHealthCheckResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
			},
			rateLimit: true,
			detail: singleDetail,
		},
	)
	.get(
		"/email-health-check",
		async ({ query }) => {
			const result = await singleEmailHealthCheckController(query.email);
			useLogger().set({
				domain: result.domain,
				verdict: result.verdict,
				healthStatus: result.health.status,
			});
			log.info("email-health-check", "Evaluated single address");
			return result;
		},
		{
			query: ToolsModel.emailHealthCheckQuery,
			response: {
				200: ToolsModel.emailHealthCheckResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
			},
			rateLimit: true,
			detail: { ...singleDetail, hide: true },
		},
	)
	.post(
		"/email-health-check/batch",
		async ({ body, server, request }) => {
			const clientIp = requestClientIp(request, server, "127.0.0.1");
			return await createBatchHealthCheckController({
				body: body as { emails?: string[]; file?: unknown },
				clientIp,
			});
		},
		{
			body: ToolsModel.batchCreateBody,
			response: {
				200: ToolsModel.batchCreateResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
			},
			detail: batchDetail,
		},
	)
	.get(
		"/email-health-check/batch/:token",
		async ({ params: { token } }) => {
			return await pollBatchHealthCheckController(token);
		},
		{
			params: t.Object({
				token: t.String({
					description: "The unique batch job token returned from /batch.",
					maxLength: 64,
				}),
			}),
			response: {
				200: ToolsModel.batchPollResponse,
				400: ToolsModel.errorResponse,
				404: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
			},
			pollRateLimit: true,
			detail: pollDetail,
		},
	);
