import { cachedStatusTool, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { domainAgeController } from "./domain-age.controllers";

/** Per-IP limited, cached and charged to the global DNS budget (see lib/fanout). */
function run(
	body: Parameters<typeof domainAgeController>[0]["body"],
	set: { status?: number | string },
	input: string,
) {
	if (!body.domain?.trim()) return domainAgeController({ body, set });
	return cachedStatusTool({
		tool: "domain-age",
		input,
		ttlSeconds: 3600,
		dnsCost: DNS_COST.domainAge,
		set,
		run: (localSet) => domainAgeController({ body, set: localSet }),
	});
}

export const domainAgeRoute = new Elysia()
	.use(rateLimitPlugin)
	.post("/domain-age", ({ body, set }) => run(body, set, body.domain ?? ""), {
		rateLimit: true,
		body: ToolsModel.domainAgeBody,
		response: {
			200: ToolsModel.domainAgeResponse,
			400: ToolsModel.errorResponse,
			429: ToolsModel.errorResponse,
			500: ToolsModel.errorResponse,
		},
		detail: {
			tags: ["Tools"],
			summary: "Domain age check",
			description:
				"Inspects domain registration age via RDAP and combines it with SPF/DKIM/DMARC status to evaluate mailbox filter cold-domain risk.",
		},
	})
	.get(
		"/domain-age",
		({ query, set }) => run({ domain: query.domain }, set, query.domain ?? ""),
		{
			rateLimit: true,
			query: ToolsModel.domainAgeQuery,
			response: {
				200: ToolsModel.domainAgeResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "Domain Age & Warmup Checker (GET)",
				hide: true,
				description:
					"Check domain registration age and warmup guidance via GET query parameters.",
			},
		},
	);
