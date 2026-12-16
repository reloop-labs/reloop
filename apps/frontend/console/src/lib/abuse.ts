import { adminGet } from "@fe/console/lib/admin-api";
import { useMemo } from "react";
import useSWR, { type SWRResponse } from "swr";

/** Shown to the customer when an admin restricts from the console (prefilled, editable). */
export const DEFAULT_RESTRICTION_MESSAGE =
	"We paused sending on your account because recent emails looked like phishing or scam messages. If this is a mistake, message our team here and we'll review it quickly.";

export const RESTRICTION_MESSAGE_MAX = 1000;
export const RESTRICTION_REASON_MAX = 500;

export type AbuseQueueStatus = "open" | "restricted" | "all";

export type AbuseRestriction = {
	at: string;
	/** `auto`, or the admin user id that restricted it. */
	by: string | null;
	/** Customer-visible message. */
	message: string | null;
	/** Internal reason. */
	reason: string | null;
};

export type AbuseQueueItem = {
	organizationId: string;
	name: string;
	status: string;
	restricted: AbuseRestriction | null;
	openEvents: number;
	highEvents24h: number;
	strongEvidence: boolean;
	lastEventAt: string | null;
	topReasons: string[];
	riskScore: number | null;
	riskLevel: string | null;
};

export type AbuseQueueStats = {
	openOrgs: number;
	restrictedOrgs: number;
	eventsToday: number;
	autoRestrictionsToday: number;
};

export type AbuseQueueResponse = {
	items: AbuseQueueItem[];
	total: number;
	stats: AbuseQueueStats;
};

export type AbuseEventStatus = "open" | "dismissed" | "actioned";

export type AbuseEvent = {
	id: string;
	organizationId: string;
	organizationName: string | null;
	emailLogId: string | null;
	source: "api" | "smtp" | "reputation" | string;
	severity: "medium" | "high" | string;
	action: "blocked" | "allowed" | string;
	strongEvidence: boolean;
	reasons: string[];
	evidence: string[];
	fromEmail: string | null;
	subject: string | null;
	recipientCount: number | null;
	urls: string[];
	bodyExcerpt: string | null;
	status: AbuseEventStatus;
	reviewedBy: string | null;
	reviewedAt: string | null;
	reviewNote: string | null;
	createdAt: string;
};

export type AbuseEventsResponse = {
	items: AbuseEvent[];
	total: number;
};

/** The queue's max `?limit=` (1-200). */
const RESTRICTED_LOOKUP_LIMIT = 200;

/**
 * Restricted organizations, fetched once and shared (SWR dedupes the key)
 * so lists that lack a restriction flag (support inbox) can badge rows.
 */
export function useRestrictedOrgs(): {
	restricted: Map<string, AbuseQueueItem>;
	mutate: SWRResponse<AbuseQueueResponse>["mutate"];
} {
	const { data, mutate } = useSWR<AbuseQueueResponse>(
		["/abuse/queue", "restricted-lookup"],
		() =>
			adminGet<AbuseQueueResponse>("/abuse/queue", {
				status: "restricted",
				limit: RESTRICTED_LOOKUP_LIMIT,
				offset: 0,
			}),
		{ revalidateOnFocus: false, shouldRetryOnError: false },
	);
	const restricted = useMemo(() => {
		const map = new Map<string, AbuseQueueItem>();
		for (const item of data?.items ?? []) map.set(item.organizationId, item);
		return map;
	}, [data]);
	return { restricted, mutate };
}

/**
 * Queue row for a single organization (restriction + open event counts).
 * `q` matches the org id; `null` means the org has no abuse activity and
 * is not restricted.
 */
export function useOrgAbuseSummary(
	org: { id: string } | null | undefined,
): SWRResponse<AbuseQueueItem | null> {
	return useSWR<AbuseQueueItem | null>(
		org ? ["/abuse/queue", "org", org.id] : null,
		async () => {
			if (!org) return null;
			const res = await adminGet<AbuseQueueResponse>("/abuse/queue", {
				status: "all",
				q: org.id,
				limit: 10,
				offset: 0,
			});
			return res.items.find((i) => i.organizationId === org.id) ?? null;
		},
		{ shouldRetryOnError: false },
	);
}

/** DBL listing names as the mail/domain services emit them (`dbl_link:<host>:<code>`). */
const DBL_CODES: Record<string, string> = {
	spam: "spam",
	phish: "phishing",
	malware: "malware",
	botnet: "botnet C&C",
	abused_spam: "abused legit spam",
	abused_redirector: "abused redirector",
	abused_phish: "abused legit phish",
	abused_malware: "abused legit malware",
	abused_botnet: "abused legit botnet",
};

/** DBL listings that count as strong evidence (the "abused legit" ones do not). */
const STRONG_DBL_CODES = new Set(["spam", "phish", "malware", "botnet"]);

/** Safe Browsing threat types, lowercased as the services emit them. */
const SAFE_BROWSING_THREATS: Record<string, string> = {
	malware: "malware",
	social_engineering: "phishing / social engineering",
	unwanted_software: "unwanted software",
	potentially_harmful_application: "harmful app",
};

/** Splits `<host>:<code>` on the last colon (hosts never contain one). */
function hostAndCode(rest: string): [string, string | null] {
	const idx = rest.lastIndexOf(":");
	if (idx <= 0) return [rest, null];
	return [rest.slice(0, idx), rest.slice(idx + 1)];
}

export type EvidenceLabel = {
	label: string;
	/** Host or other subject the evidence is about. */
	detail: string | null;
	/** Strong signals (DBL, Safe Browsing, credential form). */
	strong: boolean;
};

/** Machine evidence code → readable label (unknown codes pass through). */
export function describeEvidence(code: string): EvidenceLabel {
	const sep = code.indexOf(":");
	const kind = sep === -1 ? code : code.slice(0, sep);
	const rest = sep === -1 ? "" : code.slice(sep + 1);
	switch (kind) {
		case "credential_form":
			return {
				label: "Credential-harvest form (password, card or seed phrase)",
				detail: null,
				strong: true,
			};
		case "link_text_mismatch":
			return {
				label: "Link text shows a different domain than its target",
				detail: null,
				strong: false,
			};
		case "lookalike_link":
			return {
				label: "Lookalike link domain",
				detail: rest || null,
				strong: false,
			};
		case "lookalike_from":
			return {
				label: "Lookalike From domain",
				detail: rest || null,
				strong: false,
			};
		case "brand_spoof":
			return {
				label: "Brand spoofing",
				detail: rest || null,
				strong: false,
			};
		case "dbl_link": {
			const [host, c] = hostAndCode(rest);
			const code = c?.toLowerCase() ?? null;
			const meaning = code ? (DBL_CODES[code] ?? code) : null;
			return {
				label: `Spamhaus DBL listed${meaning ? ` (${meaning})` : ""}`,
				detail: host || null,
				strong: code === null || STRONG_DBL_CODES.has(code),
			};
		}
		case "safe_browsing": {
			const [host, threat] = hostAndCode(rest);
			const meaning = threat
				? (SAFE_BROWSING_THREATS[threat.toLowerCase()] ??
					threat.toLowerCase().replaceAll("_", " "))
				: null;
			return {
				label: `Google Safe Browsing match${meaning ? ` (${meaning})` : ""}`,
				detail: host || null,
				strong: true,
			};
		}
		case "external_form":
			return {
				label: "Form posts to another site",
				detail: rest || null,
				strong: false,
			};
		case "phrase":
			return {
				label: "Phishing lure phrase",
				detail: rest ? rest.replaceAll("_", " ") : null,
				strong: false,
			};
		default:
			return { label: code.replaceAll("_", " "), detail: null, strong: false };
	}
}

/** Who restricted: "Automatic" for `auto`, else a shortened admin id. */
export function restrictedByLabel(by: string | null | undefined): string {
	if (!by) return "Unknown";
	if (by === "auto") return "Automatic";
	return `Admin ${by.length > 10 ? `${by.slice(0, 10)}…` : by}`;
}
