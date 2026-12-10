import { cachedFanout, DNS_COST } from "@be/tools/lib/fanout";
import { rateLimitPlugin } from "@be/tools/middleware/rate-limit";
import { ToolsModel } from "@be/tools/model/tools.model";
import { Elysia } from "elysia";
import { log } from "evlog";
import { evlog, useLogger } from "evlog/elysia";
import { checkBlocklistController } from "./blocklist-check.controllers";
import {
	DNSBL_COUNT,
	DOMAIN_DNSBL_COUNT,
	IP_DNSBL_COUNT,
} from "./dnsbl-providers";

async function runCheck(target: string) {
	// ~450 DNSBL queries per miss: cached, de-duplicated and charged globally.
	// Empty input is rejected by the controller before any DNS: don't charge it.
	const result = !target.trim()
		? await checkBlocklistController(target)
		: await cachedFanout({
				tool: "blocklist-check",
				input: target,
				ttlSeconds: 300,
				dnsCost: DNS_COST.blocklist,
				run: () => checkBlocklistController(target),
			});
	useLogger().set({
		target: result.target,
		ip: result.resolvedIp,
		listedCount: result.listedCount,
		isClean: result.isClean,
	});
	log.info("blocklist-check", "Queried public DNSBL zones");
	return result;
}

const detail = {
	tags: ["Tools"],
	summary: "Blocklist check",
	description: `Queries ${IP_DNSBL_COUNT} IP DNSBLs and ${DOMAIN_DNSBL_COUNT} domain URI lists (${DNSBL_COUNT} public DNS zones). These are DNS blocklists, not websites. Failed or refused queries are errors, not clean. Public and rate limited per IP. The target is logged; results are not stored.`,
};

export const blocklistCheckRoute = new Elysia()
	.use(evlog())
	.use(rateLimitPlugin)
	.post("/blocklist-check", async ({ body }) => runCheck(body.target), {
		body: ToolsModel.blocklistCheckBody,
		response: {
			200: ToolsModel.blocklistCheckResponse,
			400: ToolsModel.errorResponse,
			429: ToolsModel.errorResponse,
		},
		heavyRateLimit: true,
		detail,
	})
	.get("/blocklist-check", async ({ query }) => runCheck(query.target), {
		query: ToolsModel.blocklistCheckQuery,
		response: {
			200: ToolsModel.blocklistCheckResponse,
			400: ToolsModel.errorResponse,
			429: ToolsModel.errorResponse,
		},
		heavyRateLimit: true,
		detail: { ...detail, hide: true },
	});
