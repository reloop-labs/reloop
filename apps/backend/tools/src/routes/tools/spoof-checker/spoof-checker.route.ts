import { cachedStatusTool, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { spoofCheckerController } from "./spoof-checker.controllers";

/** Per-IP limited, cached and charged to the global DNS budget (see lib/fanout). */
function run(
	body: Parameters<typeof spoofCheckerController>[0]["body"],
	set: { status?: number | string },
	input: string,
) {
	if (!body.domain?.trim()) return spoofCheckerController({ body, set });
	return cachedStatusTool({
		tool: "spoof-checker",
		input,
		ttlSeconds: 60,
		dnsCost: DNS_COST.authChecker,
		set,
		run: (localSet) => spoofCheckerController({ body, set: localSet }),
	});
}

export const spoofCheckerRoute = new Elysia()
	.use(rateLimitPlugin)
	.post(
		"/spoof-checker",
		({ body, set }) => run(body, set, body.domain ?? ""),
		{
			rateLimit: true,
			body: ToolsModel.spoofCheckerBody,
			response: {
				200: ToolsModel.spoofCheckerResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "Spoof check",
				description:
					"Answers whether attackers can forge email from your domain without permission. Analyzes DMARC enforcement policies, SPF '+all' loopholes, and subdomain vulnerabilities.",
			},
		},
	)
	.get(
		"/spoof-checker",
		({ query, set }) => run({ domain: query.domain }, set, query.domain ?? ""),
		{
			rateLimit: true,
			query: ToolsModel.spoofCheckerQuery,
			response: {
				200: ToolsModel.spoofCheckerResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "Email Spoofing Vulnerability Checker (GET)",
				hide: true,
				description:
					"Query email spoofing status via HTTP GET query parameters.",
			},
		},
	);
