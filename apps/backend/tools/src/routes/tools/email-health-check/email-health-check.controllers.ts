import crypto from "node:crypto";
import { chargeGlobalBudget, DNS_COST } from "@be/tools/lib/fanout";
import { consumeWindow } from "@be/tools/middleware/rate-limit";
import type { ToolsModel } from "@be/tools/model/tools.model";
import { checkImplicitMx } from "@be/tools/routes/tools/temp-email-checker/mx-lookup";
import {
	type TempEmailCheckerDeps,
	tempEmailCheckerController,
} from "@be/tools/routes/tools/temp-email-checker/temp-email-checker.controllers";
import { toolsConfig } from "@be/tools/tools.config";
import { redis } from "@be/tools/utils/loader";
import { createError, log } from "evlog";
import { parseCsvOrTextContent, parseJsonEmailArray } from "./csv-parser";
import {
	createBatchJobRecord,
	deriveHealthPresentation,
	getBatchJobRecord,
	processBatchJob,
} from "./job-processor";

export async function singleEmailHealthCheckController(
	input: string,
	deps: TempEmailCheckerDeps = {},
): Promise<ToolsModel.EmailHealthCheckResponse> {
	const check = await tempEmailCheckerController(input, deps);

	let isImplicit = false;
	if (check.domain && check.mxRecords.length === 0) {
		isImplicit = await checkImplicitMx(check.domain);
	}

	const health = deriveHealthPresentation(input, check, isImplicit);
	const effectiveVerdict =
		check.mxRecords.length === 0 && check.verdict === "deliverable"
			? "invalid"
			: check.verdict;

	return {
		...check,
		verdict: effectiveVerdict,
		health,
	};
}

// 128 bits: the token is the only thing guarding the uploaded addresses.
function generateJobToken(): string {
	return crypto.randomBytes(16).toString("hex");
}

/** Batch jobs running in this process right now, across all callers. */
let activeBatchJobs = 0;

export function activeBatchJobCount(): number {
	return activeBatchJobs;
}

async function checkBatchRateLimit(clientIp: string): Promise<void> {
	const key = `rate-limit:email-health-batch:${clientIp}`;
	try {
		// consumeWindow re-arms a counter that lost its TTL, which would
		// otherwise lock this IP out of batch checks forever.
		const { count } = await consumeWindow(key, 3600);
		if (count > toolsConfig.constants.maxBatchJobsPerIpPerHour) {
			throw createError({
				status: 429,
				message: "Batch rate limit exceeded",
				why: `This endpoint allows ${toolsConfig.constants.maxBatchJobsPerIpPerHour} batch checks per hour from one IP.`,
				fix: "Wait before submitting another batch file or verify addresses individually.",
			});
		}
	} catch (error) {
		if ((error as { status?: number }).status === 429) throw error;
		// fail open on redis errors
	}
}

export async function createBatchHealthCheckController(
	params: {
		body?: { emails?: string[]; file?: unknown };
		clientIp: string;
	},
	deps: TempEmailCheckerDeps = {},
): Promise<ToolsModel.BatchCreateResponse> {
	// Each job runs up to ~3,000 DNS queries in this process. Cap how many run
	// at once so concurrent uploads can't exhaust the event loop or resolver.
	if (activeBatchJobs >= toolsConfig.constants.maxConcurrentBatchJobs) {
		throw createError({
			status: 503,
			message: "Batch checks are busy",
			why: "Too many batch checks are running right now.",
			fix: "Try again in a minute.",
		});
	}

	await checkBatchRateLimit(params.clientIp);

	let parsed = {
		emails: [] as string[],
		totalUploaded: 0,
		totalUnique: 0,
		duplicatesRemoved: 0,
	};

	const file = params.body?.file;
	const emails = params.body?.emails;

	if (
		file &&
		typeof file === "object" &&
		"text" in file &&
		typeof (file as { text: unknown }).text === "function"
	) {
		// Multipart file upload (Blob/File)
		const blob = file as Blob;
		if (blob.size > toolsConfig.constants.maxBatchCsvBytes) {
			throw createError({
				status: 400,
				message: "File too large",
				why: `Maximum CSV file size is ${Math.round(toolsConfig.constants.maxBatchCsvBytes / 1024)} KB.`,
				fix: "Compress or trim your file to under 512 KB.",
			});
		}
		const text = await blob.text();
		parsed = parseCsvOrTextContent(text);
	} else if (typeof file === "string") {
		// Plain text string payload
		parsed = parseCsvOrTextContent(file);
	} else if (Array.isArray(emails)) {
		// JSON array
		parsed = parseJsonEmailArray(emails);
	} else {
		throw createError({
			status: 400,
			message: "Missing emails or file",
			why: "Request must include either an 'emails' array or a CSV 'file'.",
			fix: "Provide an array of email strings or upload a .csv / .txt file.",
		});
	}

	await chargeGlobalBudget(
		"dns",
		parsed.emails.length * DNS_COST.batchPerAddress,
		toolsConfig.TOOLS_DNS_QUERIES_PER_MINUTE,
		60,
	);

	const token = generateJobToken();
	await createBatchJobRecord(
		token,
		parsed.totalUploaded,
		parsed.totalUnique,
		parsed.duplicatesRemoved,
	);

	// Start processing in background (non-blocking). The slot is taken
	// synchronously so a burst of requests can't all pass the check above.
	activeBatchJobs++;
	void processBatchJob(token, parsed.emails, deps).finally(() => {
		activeBatchJobs--;
	});

	log.info(
		"email-health-check",
		`Created batch job (${parsed.totalUnique} unique, ${parsed.duplicatesRemoved} duplicates removed)`,
	);

	return {
		token,
		status: "queued",
		pollUrl: `/api/tools/v1/email-health-check/batch/${token}`,
	};
}

export async function pollBatchHealthCheckController(
	token: string,
): Promise<ToolsModel.BatchPollResponse> {
	const job = await getBatchJobRecord(token);
	if (!job) {
		throw createError({
			status: 404,
			message: "Job not found",
			why: "The batch job token does not exist or has expired (1-hour retention).",
			fix: "Submit a new batch request to evaluate your list.",
		});
	}

	return {
		token: job.token,
		status: job.status,
		createdAt: job.createdAt,
		completedAt: job.completedAt,
		totalUploaded: job.totalUploaded,
		totalUnique: job.totalUnique,
		duplicatesRemoved: job.duplicatesRemoved,
		results: job.results,
		summary: job.summary,
		error: job.error,
	};
}
