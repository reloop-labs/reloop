import { cachedStatusTool, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { authCheckerController } from "./auth-checker.controllers";

/** Per-IP limited, cached and charged to the global DNS budget (see lib/fanout). */
function run(
	body: Parameters<typeof authCheckerController>[0]["body"],
	set: { status?: number | string },
	input: string,
) {
	if (!body.domain?.trim()) return authCheckerController({ body, set });
	return cachedStatusTool({
		tool: "auth-checker",
		input,
		ttlSeconds: 60,
		dnsCost: DNS_COST.authChecker,
		set,
		run: (localSet) => authCheckerController({ body, set: localSet }),
	});
}

export const authCheckerRoute = new Elysia()
	.use(rateLimitPlugin)
	.post(
		"/auth-checker",
		({ body, set }) =>
			run(body, set, `${body.domain ?? ""}|${body.selector ?? ""}`),
		{
			rateLimit: true,
			body: ToolsModel.authCheckerBody,
			response: {
				200: ToolsModel.authCheckerResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "SPF / DKIM / DMARC check",
				description:
					"Audit sending domain authentication records against RFC standards. Evaluates SPF mechanism limits, DKIM cryptographic public keys, DMARC alignment policies, and MX server reachability.",
			},
		},
	)
	.get(
		"/auth-checker",
		({ query, set }) =>
			run(
				{ domain: query.domain, selector: query.selector },
				set,
				`${query.domain ?? ""}|${query.selector ?? ""}`,
			),
		{
			rateLimit: true,
			query: ToolsModel.authCheckerQuery,
			response: {
				200: ToolsModel.authCheckerResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "SPF, DKIM, DMARC & MX Email Authentication Checker (GET)",
				hide: true,
				description:
					"Query email authentication status via HTTP GET query parameters.",
			},
		},
	);
