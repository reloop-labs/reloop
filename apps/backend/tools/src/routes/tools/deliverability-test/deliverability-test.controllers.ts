import crypto from "node:crypto";
import { consumeWindow } from "@be/tools/middleware/rate-limit";
import { toolsConfig } from "@be/tools/tools.config";
import { redis } from "@be/tools/utils/loader";
import { createError, log } from "evlog";
import { analyzeInboundEmail } from "./analyzer";
import type {
	CreateSessionResponse,
	DeliverabilitySession,
	GetSessionResponse,
} from "./deliverability-test.types";

type IngestResult = {
	success: boolean;
	token?: string;
	error?: string;
};

/**
 * 128 bits. The token is the only secret behind a session: anyone who can
 * guess it can read the report or, by mailing the tester address, overwrite
 * it. 32 bits (the old size) fell to a single request scanning candidates.
 */
const TOKEN_BYTES = 16;
const TOKEN_HEX = /^[a-f0-9]{32}$/;
/** Pre-128-bit sessions (8 hex) stay pollable until they expire. */
const POLLABLE_TOKEN_HEX = /^(?:[a-f0-9]{8}|[a-f0-9]{32})$/;

/** At most this many tokens are looked up per inbound message. */
const MAX_TOKEN_CANDIDATES = 3;
/** Only the start of the message is scanned for headers. */
const MAX_HEADER_SCAN_CHARS = 64 * 1024;

function generateToken(): string {
	return crypto.randomBytes(TOKEN_BYTES).toString("hex");
}

/** Constant-time string equality, so the comparison leaks nothing about `expected`. */
export function tokensMatch(actual: string, expected: string): boolean {
	const a = Buffer.from(actual);
	const b = Buffer.from(expected);
	return a.length === b.length && crypto.timingSafeEqual(a, b);
}

function buildTesterAddress(token: string): string {
	if (toolsConfig.TESTER_EMAIL?.includes("@")) {
		const [user, domain] = toolsConfig.TESTER_EMAIL.split("@");
		return `${user}+${token}@${domain}`;
	}
	const domain = toolsConfig.TESTER_DOMAIN || "mail-test.reloop.email";
	return `${token}@${domain}`;
}

function normalizeToken(raw: string): string {
	let cleaned = raw.trim().toLowerCase().slice(0, 320);
	if (cleaned.includes("@")) {
		cleaned = cleaned.split("@")[0] || cleaned;
	}
	if (cleaned.includes("+")) {
		cleaned = cleaned.split("+")[1] || cleaned;
	}
	return cleaned.replace(/^test[-_]/, "");
}

export async function createDeliverabilityTestSession(
	clientIp: string,
): Promise<CreateSessionResponse> {
	const rateLimitKey = `rate-limit:deliverability-session:${clientIp}`;
	try {
		// consumeWindow re-arms a counter that lost its TTL; a bare INCR +
		// EXPIRE-on-first-hit would lock this IP out forever if EXPIRE failed.
		const { count } = await consumeWindow(rateLimitKey, 3600);
		if (count > toolsConfig.constants.maxSessionPerIpPerHour) {
			throw createError({
				status: 429,
				message: "Rate limit exceeded",
				why: `Too many test sessions created from this IP (limit: ${toolsConfig.constants.maxSessionPerIpPerHour} per hour).`,
				fix: "Wait a few minutes or reuse your active test address.",
			});
		}
	} catch (error) {
		if ((error as { status?: number }).status === 429) throw error;
	}

	const rawToken = generateToken();
	const token = `test-${rawToken}`;
	const address = buildTesterAddress(token);
	const now = new Date();
	const expiresAt = new Date(
		now.getTime() + toolsConfig.constants.testSessionTtlSeconds * 1000,
	).toISOString();

	const session: DeliverabilitySession = {
		token,
		address,
		status: "pending",
		createdAt: now.toISOString(),
		expiresAt,
	};

	const sessionKey = `deliverability-test:${rawToken}`;
	await redis.set(
		sessionKey,
		session,
		toolsConfig.constants.testSessionTtlSeconds,
	);
	await redis.set(
		`deliverability-test:${token}`,
		session,
		toolsConfig.constants.testSessionTtlSeconds,
	);

	log.info("DeliverabilityTest", "Created deliverability test session");

	return {
		token,
		address,
		expiresAt,
		pollUrl: `${toolsConfig.BASE_URL}/api/tools/v1/deliverability-test/${token}`,
	};
}

export async function getDeliverabilityTestSession(
	tokenParam: string,
): Promise<GetSessionResponse> {
	const rawToken = normalizeToken(tokenParam);
	const session = POLLABLE_TOKEN_HEX.test(rawToken)
		? await redis.get<DeliverabilitySession>(`deliverability-test:${rawToken}`)
		: null;

	if (!session || !tokensMatch(session.token, `test-${rawToken}`)) {
		return {
			token: tokenParam.slice(0, 80),
			address: "",
			status: "expired",
			createdAt: new Date().toISOString(),
			expiresAt: new Date().toISOString(),
			error:
				"Test session not found or has expired. Tests are automatically deleted after 24 hours.",
		};
	}

	return {
		token: session.token,
		address: session.address,
		status: session.status,
		createdAt: session.createdAt,
		expiresAt: session.expiresAt,
		report: session.report,
		error: session.error,
	};
}

/**
 * The header block, unfolded, capped at MAX_HEADER_SCAN_CHARS. Everything
 * below runs on attacker-supplied MIME, so it only uses linear-time scans.
 */
function headerLines(rawMime: string): string[] {
	const head = rawMime.slice(0, MAX_HEADER_SCAN_CHARS);
	const blank = head.search(/\r?\n\r?\n/);
	const block = blank === -1 ? head : head.slice(0, blank);
	const lines: string[] = [];
	for (const line of block.split(/\r?\n/)) {
		const last = lines.length - 1;
		if ((line.startsWith(" ") || line.startsWith("\t")) && last >= 0) {
			lines[last] += ` ${line.trim()}`;
		} else {
			lines.push(line);
		}
	}
	return lines;
}

// Where the tester address can appear: the recipient headers, plus Received
// ("for <addr>") because some hops rewrite To: to the base mailbox.
const RECIPIENT_HEADERS = new Set([
	"x-original-to",
	"x-forwarded-to",
	"envelope-to",
	"delivered-to",
	"to",
	"received",
]);

/**
 * Up to MAX_TOKEN_CANDIDATES 128-bit tokens (`test-<32 hex>`) from the
 * recipient headers, in header order. Bounded so one message can't make us
 * probe Redis for thousands of guessed tokens.
 */
export function collectTesterTokenCandidates(rawMime: string): string[] {
	const candidates: string[] = [];
	for (const line of headerLines(rawMime)) {
		const colon = line.indexOf(":");
		if (colon <= 0) continue;
		if (!RECIPIENT_HEADERS.has(line.slice(0, colon).trim().toLowerCase())) {
			continue;
		}
		// Fixed-length token: linear scan, no backtracking.
		for (const match of line.matchAll(/test-([a-f0-9]{32})(?![a-f0-9])/gi)) {
			const token = (match[1] ?? "").toLowerCase();
			if (!TOKEN_HEX.test(token) || candidates.includes(token)) continue;
			candidates.push(token);
			if (candidates.length >= MAX_TOKEN_CANDIDATES) return candidates;
		}
	}
	return candidates;
}

async function findSessionForInboundMime(
	rawMime: string,
): Promise<{ session: DeliverabilitySession; rawToken: string } | null> {
	for (const rawToken of collectTesterTokenCandidates(rawMime)) {
		const session = await redis.get<DeliverabilitySession>(
			`deliverability-test:${rawToken}`,
		);
		if (session && tokensMatch(session.token, `test-${rawToken}`)) {
			return { session, rawToken };
		}
	}
	return null;
}

async function persistSession(
	session: DeliverabilitySession,
	rawToken: string,
	patch: Partial<DeliverabilitySession>,
): Promise<DeliverabilitySession> {
	const updatedSession: DeliverabilitySession = {
		...session,
		...patch,
	};
	await redis.set(
		`deliverability-test:${rawToken}`,
		updatedSession,
		toolsConfig.constants.testSessionTtlSeconds,
	);
	await redis.set(
		`deliverability-test:${session.token}`,
		updatedSession,
		toolsConfig.constants.testSessionTtlSeconds,
	);
	return updatedSession;
}

async function completeTesterAnalysis(
	session: DeliverabilitySession,
	rawToken: string,
	rawMime: string,
): Promise<IngestResult> {
	try {
		const report = await analyzeInboundEmail(rawMime);
		await persistSession(session, rawToken, {
			status: "received",
			report,
		});
		log.info(
			"DeliverabilityTest",
			`Completed test score=${report.score}/10 verdict=${report.verdict}`,
		);
		return { success: true, token: session.token };
	} catch (analyzeError) {
		const message =
			analyzeError instanceof Error
				? analyzeError.message
				: String(analyzeError);
		await persistSession(session, rawToken, {
			status: "error",
			error: message,
		});
		log.error({
			message: "Error analyzing inbound tester email",
			error: message,
		});
		return { success: false, token: session.token, error: message };
	}
}

export async function processInboundTesterEmail(
	rawMime: string,
): Promise<IngestResult> {
	try {
		if (rawMime.length > toolsConfig.constants.maxInternalInjectBytes) {
			return { success: false, error: "Message too large to analyze" };
		}

		const found = await findSessionForInboundMime(rawMime);
		if (!found) {
			// Recipient addresses are personal data: debug only, and never echoed.
			log.debug("DeliverabilityTest", "No active test session for message");
			return {
				success: false,
				error: "No active test session for this message",
			};
		}

		const { session, rawToken } = found;
		log.info("DeliverabilityTest", "Running analyzer suite for a test session");
		return await completeTesterAnalysis(session, rawToken, rawMime);
	} catch (error) {
		log.error({
			message: "Error processing inbound tester email",
			error: error instanceof Error ? error.message : String(error),
		});
		return {
			success: false,
			error: "Could not process the message",
		};
	}
}
