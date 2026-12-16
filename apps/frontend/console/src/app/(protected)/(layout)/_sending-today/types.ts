/** `GET /emails/by-organization` sort keys. */
export const ORG_SORTS = [
	"sent",
	"delivered",
	"bounced",
	"failed",
	"bounceRate",
	"lastSentAt",
] as const;
export type OrgSort = (typeof ORG_SORTS)[number];

export const SORT_ORDERS = ["desc", "asc"] as const;
export type SortOrder = (typeof SORT_ORDERS)[number];

export type OrgSendingRow = {
	organizationId: string;
	name: string;
	slug: string;
	/** `organization_plan.plan_id`, or "free". */
	plan: string;
	/** `organization.status`. */
	status: string;
	restricted: boolean;
	isSuspect: boolean;
	/** Open abuse events in the window. */
	openAbuseEvents: number;
	sent: number;
	delivered: number;
	pending: number;
	bounced: number;
	failed: number;
	complained: number;
	deliveryRate: number;
	bounceRate: number;
	failureRate: number;
	lastSentAt: string | null;
	topDomains: Array<{ domain: string; sent: number }>;
};

export type SendingTotals = {
	sent: number;
	delivered: number;
	pending: number;
	bounced: number;
	failed: number;
	complained: number;
	organizations: number;
};

export type OrgSendingResponse = {
	items: OrgSendingRow[];
	total: number;
	/** Largest `sent` among the matching organizations, on any page. */
	maxSent: number;
	totals: SendingTotals;
	/** When the server computed these numbers (cached up to 30s). */
	generatedAt: string;
};

/** Item from `GET /emails` (only the fields this page reads). */
export type EmailListItem = {
	id: string;
	organizationId: string;
	/** Null when the organization no longer exists. */
	organizationName: string | null;
	fromEmail: string;
	toEmails: string[] | unknown;
	subject: string;
	status: string;
	createdAt: string;
};

/** `total` is null when the request passed `count: false`. */
export type EmailListResponse = {
	items: EmailListItem[];
	total: number | null;
};
