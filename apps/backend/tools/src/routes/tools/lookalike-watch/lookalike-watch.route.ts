import { cachedStatusTool, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { lookalikeWatchController } from "./lookalike-watch.controllers";

/** Per-IP limited, cached and charged to the global DNS budget (see lib/fanout). */
function run(
	body: Parameters<typeof lookalikeWatchController>[0]["body"],
	set: { status?: number | string },
	input: string,
) {
	if (!body.domain?.trim()) return lookalikeWatchController({ body, set });
	return cachedStatusTool({
		tool: "lookalike-watch",
		input,
		ttlSeconds: 3600,
		dnsCost: DNS_COST.lookalike,
		set,
		run: (localSet) => lookalikeWatchController({ body, set: localSet }),
	});
}

export const lookalikeWatchRoute = new Elysia()
	.use(rateLimitPlugin)
	.post(
		"/lookalike-watch",
		({ body, set }) => run(body, set, body.domain ?? ""),
		{
			heavyRateLimit: true,
			body: ToolsModel.lookalikeWatchBody,
			response: {
				200: ToolsModel.lookalikeWatchResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "Lookalike watch",
				description:
					"Generates bounded candidate permutations (TLDs, typos, affixes, homoglyphs) and scans public DNS to detect registered lookalike domains that can send email.",
			},
		},
	)
	.get(
		"/lookalike-watch",
		({ query, set }) => run({ domain: query.domain }, set, query.domain ?? ""),
		{
			heavyRateLimit: true,
			query: ToolsModel.lookalikeWatchQuery,
			response: {
				200: ToolsModel.lookalikeWatchResponse,
				400: ToolsModel.errorResponse,
				429: ToolsModel.errorResponse,
				500: ToolsModel.errorResponse,
			},
			detail: {
				tags: ["Tools"],
				summary: "Lookalike Domain Watch (GET)",
				hide: true,
				description: "Query lookalike domain scan via HTTP GET parameters.",
			},
		},
	);
