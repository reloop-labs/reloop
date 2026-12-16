export type UserOrganization = UserDetail["organizations"][number];
export type UserApiKey = UserDetail["apiKeys"][number];
export type UserSupportConversation =
	UserDetail["supportConversations"][number];

export type UserDetail = {
	id: string;
	name: string;
	email: string;
	image: string | null;
	role: string;
	banned: boolean;
	banReason: string | null;
	banExpires: string | null;
	emailVerified: boolean;
	activeOrganizationId: string | null;
	createdAt: string;
	updatedAt: string;
	isSuspect?: boolean;
	suspectReason?: string | null;
	suspectSeverity?: "low" | "medium" | "high" | "critical" | null;
	suspectCategory?: "spam" | "phishing" | "fraud" | "abuse" | "other" | null;
	suspectUpdatedAt?: string | null;
	organizations: Array<{
		memberId: string;
		role: string;
		joinedAt: string;
		id: string;
		name: string;
		slug: string;
		status: string;
		billingEmail: string | null;
		domainCount: number;
		creditsRemaining: number | null;
		creditsUsed: number | null;
		monthlyCredits: number | null;
		prepaidCredits: number | null;
		prepaidExpiresAt: string | null;
		planId: string | null;
	}>;
	apiKeys: Array<{
		id: string;
		name: string | null;
		prefix: string | null;
		start: string | null;
		enabled: boolean;
		organizationId: string;
		organizationName: string;
		requestCount: number;
		lastRequest: string | null;
		expiresAt: string | null;
		createdAt: string;
	}>;
	supportConversations: Array<{
		id: string;
		status: "open" | "closed";
		organizationId: string | null;
		lastMessageAt: string;
		lastMessagePreview: string | null;
		createdAt: string;
	}>;
};

export const TABS = [
	{ id: "overview", label: "Overview" },
	{ id: "organizations", label: "Organizations" },
	{ id: "api-keys", label: "API keys" },
	{ id: "support", label: "Support" },
] as const;

export type TabId = (typeof TABS)[number]["id"];

export type ConvertMode = "comped" | "paid";
