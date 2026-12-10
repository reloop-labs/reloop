import { cachedStatusTool, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { whoSendsController } from "./who-sends.controllers";

/** Per-IP limited, cached and charged to the global DNS budget (see lib/fanout). */
function run(
	body: Parameters<typeof whoSendsController>[0]["body"],
	set: { status?: number | string },
	input: string,
) {
	if (!body.domain?.trim()) return whoSendsController({ body, set });
	return cachedStatusTool({
		tool: "who-sends",
		input,
		ttlSeconds: 60,
		dnsCost: DNS_COST.whoSends,
		set,
		run: (localSet) => whoSendsController({ body, set: localSet }),
	});
}

export const whoSendsRoute = new Elysia()
	.use(rateLimitPlugin)
	.post("/who-sends", ({ body, set }) => run(body, set, body.domain ?? ""), {
		rateLimit: true,
		body: ToolsModel.whoSendsBody,
		response: {
			200: ToolsModel.whoSendsResponse,
			400: ToolsModel.errorResponse,
			429: ToolsModel.errorResponse,
			500: ToolsModel.errorResponse,
		},
		detail: {
			tags: ["Tools"],
			summary: "Who sends this email",
			description:
				"Inspects which third-party email service providers (e.g. Google, Amazon SES, SendGrid, Mailchimp) are authorized to send email for a domain, and who owns the inbound mailbox.",
		},
	})
	.get(
		"/who-sends",
		({ query, set }) => run({ domain: query.domain }, set, query.domain ?? ""),
		{
			rateLimit: true,
			query: ToolsModel.whoSendsQuery,
			response: {
				200: ToolsModel.whoSendsResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "ESP & Sending Stack Fingerprint (GET)",
				hide: true,
				description:
					"Query authorized email senders via HTTP GET query parameters.",
			},
		},
	);
