import type { KeyedMutator } from "swr";

const PLAN_LABEL: Record<string, string> = {
	free: "Free",
	individual: "Pro",
	startup: "Growth",
	enterprise: "Enterprise",
	payg: "Pay as you go",
};

export function planLabel(planId?: string | null): string {
	return PLAN_LABEL[planId ?? "free"] ?? planId ?? "Free";
}

/** Paid tiers that show the green plan pill and the "Downgrade to Free" action. */
export function isProPlan(planId?: string | null): boolean {
	return (
		planId === "individual" || planId === "startup" || planId === "enterprise"
	);
}

export type OrgDetail = {
	id: string;
	name: string;
	slug: string;
	status: string;
	createdAt: string;
	updatedAt: string;
	billingEmail: string | null;
	billingName: string | null;
	logo: string | null;
	externalCustomerId: string | null;
	isSuspect?: boolean;
	suspectReason?: string | null;
	suspectSeverity?: "low" | "medium" | "high" | "critical" | null;
	suspectCategory?: "spam" | "phishing" | "fraud" | "abuse" | "other" | null;
	suspectUpdatedAt?: string | null;
	sendingBlock?: {
		domain: string | null;
		reason: string;
		bounceRate: number;
		complaintRate: number;
		expiresAt: string;
		createdAt: string;
	} | null;
	counts: {
		members: number;
		domains: number;
		apiKeys: number;
		templates: number;
		webhooks: number;
		mailboxes: number;
		emails: number;
		supportThreads: number;
	};
	emailStats: {
		today: { sent: number; failed: number; bounced: number; delivered: number };
		week: { sent: number; failed: number; bounced: number; delivered: number };
	};
	credits: {
		creditsUsed: number;
		creditsRemaining: number;
		monthlyCredits: number;
		status: string;
		currentPeriodStart: string;
		currentPeriodEnd: string;
		/** Unexpired pay-as-you-go balance, spent after the monthly pool. */
		prepaidCredits: number;
		prepaidExpiresAt: string | null;
	} | null;
	plan: {
		planId: string;
		monthlyEmails: number;
		dailyEmailLimit: number | null;
		overageEnabled: boolean;
		maxAgentInboxes: number;
		maxWebhooks: number;
		maxCustomDomains: number;
		maxAttachmentBytes: number;
		dataRetentionDays: number;
		dedicatedIpCount: number;
	} | null;
	members: Array<{
		id: string;
		role: string;
		userId: string;
		userName: string;
		userEmail: string;
		userImage: string | null;
		userBanned: boolean;
		userRole: string;
		createdAt: string;
	}>;
	domains: Array<{
		id: string;
		domain: string;
		status: string;
		systemVerified: boolean;
		createdAt: string;
		registrarCreatedAt: string | null;
		ageDays: number;
		ageCap?: number | null;
		dailyCap: number | null;
		dailyCapOverride?: number | null;
		sentToday: number;
		remaining: number | null;
		source: string;
		sendingBlockedAt?: string | null;
		sendingBlockedMessage?: string | null;
		sendingBlockedSource?: string | null;
	}>;
	apiKeys: Array<{
		id: string;
		name: string | null;
		prefix: string | null;
		start: string | null;
		enabled: boolean;
		userId: string;
		userEmail: string;
		requestCount: number;
		lastRequest: string | null;
		expiresAt: string | null;
		createdAt: string;
	}>;
	templates: Array<{
		id: string;
		name: string;
		status: string;
		subject: string | null;
		fromEmail: string | null;
		currentVersion: number;
		updatedAt: string;
		createdAt: string;
	}>;
	webhooks: Array<{
		id: string;
		name: string;
		url: string;
		status: string;
		createdAt: string;
		updatedAt: string;
	}>;
	mailboxes: Array<{
		id: string;
		email: string;
		displayName: string | null;
		status: string;
		domain: string | null;
		createdAt: string;
	}>;
	recentEmails: Array<{
		id: string;
		fromEmail: string;
		toEmails: unknown;
		subject: string;
		status: string;
		createdAt: string;
		sentAt: string | null;
		attachments?: Array<{
			id: string;
			filename: string;
			contentType: string;
			size: number;
		}>;
	}>;
	supportConversations: Array<{
		id: string;
		userId: string;
		status: "open" | "closed";
		lastMessageAt: string;
		lastMessagePreview: string | null;
		createdAt: string;
		userName: string | null;
		userEmail: string | null;
	}>;
	recentAudit: Array<{
		id: string;
		actorUserId: string;
		actorEmail: string | null;
		actorName: string | null;
		action: string;
		resourceType: string;
		resourceId: string | null;
		metadata: unknown;
		createdAt: string;
	}>;
};

export type OrgDomain = OrgDetail["domains"][number];

export type OrgMutate = KeyedMutator<OrgDetail>;

/** Domain whose daily cap the admin is editing (shared by Overview and Domains). */
export type CapTarget = {
	id: string;
	domain: string;
	current: number | null;
	value: string;
	reason: string;
};

/** Domain the admin is about to disable sending for. */
export type BlockTarget = {
	id: string;
	domain: string;
};

export const TABS = [
	{ id: "overview", label: "Overview" },
	{ id: "members", label: "Members" },
	{ id: "domains", label: "Domains" },
	{ id: "dedicated-ips", label: "Dedicated IPs" },
	{ id: "api-keys", label: "API keys" },
	{ id: "templates", label: "Templates" },
	{ id: "emails", label: "Emails" },
	{ id: "webhooks", label: "Webhooks" },
	{ id: "support", label: "Support" },
	{ id: "abuse", label: "Abuse" },
	{ id: "audit", label: "Audit" },
] as const;

export type TabId = (typeof TABS)[number]["id"];
