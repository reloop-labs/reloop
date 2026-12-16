/** Central query keys. Use these instead of string literals. */
export const queryKeys = {
	auth: {
		all: ["auth"] as const,
		session: () => [...queryKeys.auth.all, "session"] as const,
		setupStatus: () => [...queryKeys.auth.all, "setup-status"] as const,
		organizations: () => [...queryKeys.auth.all, "organizations"] as const,
		userInvitations: () => [...queryKeys.auth.all, "user-invitations"] as const,
		oauthPublicClient: (clientId: string) =>
			[...queryKeys.auth.all, "oauth-public-client", clientId] as const,
		accounts: () => [...queryKeys.auth.all, "accounts"] as const,
		sessions: () => [...queryKeys.auth.all, "sessions"] as const,
		connectedApps: (organizationId: string | null) =>
			[...queryKeys.auth.all, "connected-apps", organizationId] as const,
	},
	organization: {
		all: ["organization"] as const,
		members: (orgId: string) =>
			[...queryKeys.organization.all, "members", orgId] as const,
		invitations: (orgId: string) =>
			[...queryKeys.organization.all, "invitations", orgId] as const,
	},
	billing: {
		all: ["billing"] as const,
		usage: () => [...queryKeys.billing.all, "usage"] as const,
		periods: () => [...queryKeys.billing.all, "periods"] as const,
		sendingIps: () => [...queryKeys.billing.all, "sending-ips"] as const,
	},
	smtpProviders: {
		all: ["smtp-providers"] as const,
		list: () => [...queryKeys.smtpProviders.all, "list"] as const,
	},
	apiKeys: {
		all: ["api-keys"] as const,
		list: (params: {
			page: number;
			limit: number;
			status: string;
			creator: string;
			q: string;
		}) => [...queryKeys.apiKeys.all, "list", params] as const,
		detail: (id: string) => [...queryKeys.apiKeys.all, "detail", id] as const,
	},
	logs: {
		all: ["logs"] as const,
		list: (params: {
			page: number;
			limit: number;
			search: string;
			startDate: string;
			endDate: string;
			statusCode: string;
			outcome: string;
			actorId: string;
		}) => [...queryKeys.logs.all, "list", params] as const,
		detail: (id: string) => [...queryKeys.logs.all, "detail", id] as const,
	},
	contacts: {
		all: ["contacts"] as const,
		list: (params: {
			page: number;
			limit: number;
			search: string;
			status: string;
			channelId?: string;
		}) => [...queryKeys.contacts.all, "list", params] as const,
		detail: (id: string) => [...queryKeys.contacts.all, "detail", id] as const,
		activity: (email: string, orgId?: string) =>
			[...queryKeys.contacts.all, "activity", orgId ?? "org", email] as const,
		history: (contactId: string, orgId?: string) =>
			[
				...queryKeys.contacts.all,
				"history",
				orgId ?? "org",
				contactId,
			] as const,
		groups: (params: { page: number; limit: number; search: string }) =>
			[...queryKeys.contacts.all, "groups", params] as const,
		groupDetail: (id: string) =>
			[...queryKeys.contacts.all, "group-detail", id] as const,
		groupContacts: (params: {
			groupId: string;
			page: number;
			limit: number;
			search?: string;
			status?: string;
		}) => [...queryKeys.contacts.all, "group-contacts", params] as const,
		groupCount: (groupId: string) =>
			[...queryKeys.contacts.all, "group-count", groupId] as const,
		properties: (params: {
			page: number;
			limit: number;
			search: string;
			type: string;
		}) => [...queryKeys.contacts.all, "properties", params] as const,
		propertiesAll: () =>
			[...queryKeys.contacts.all, "properties", "all"] as const,
		channels: () => [...queryKeys.contacts.all, "channels"] as const,
		subscriptionActivity: (days: number) =>
			[...queryKeys.contacts.all, "subscription-activity", days] as const,
	},
	support: {
		all: ["support"] as const,
		unreadCount: () => [...queryKeys.support.all, "unread-count"] as const,
		restriction: (organizationId: string | null) =>
			[...queryKeys.support.all, "restriction", organizationId] as const,
	},
	templates: {
		all: ["templates"] as const,
		list: () => [...queryKeys.templates.all, "list"] as const,
		detail: (id: string) => [...queryKeys.templates.all, "detail", id] as const,
	},
	webhooks: {
		all: ["webhooks"] as const,
		list: (orgId: string, limit = 100) =>
			[...queryKeys.webhooks.all, "list", orgId, limit] as const,
		detail: (id: string) => [...queryKeys.webhooks.all, "detail", id] as const,
		listeners: (orgId: string) =>
			[...queryKeys.webhooks.all, "listeners", orgId] as const,
		deliveries: (params: { webhookId: string; page: number; limit: number }) =>
			[...queryKeys.webhooks.all, "deliveries", params] as const,
	},
	metrics: {
		all: ["metrics"] as const,
		emailStats: (params: {
			startDate: string;
			endDate: string;
			domain: string;
		}) => [...queryKeys.metrics.all, "email-stats", params] as const,
		engagement: (params: { campaignId?: string; days: number; tz: string }) =>
			[...queryKeys.metrics.all, "engagement", params] as const,
	},
	emails: {
		all: ["emails"] as const,
		sent: (params: {
			page: number;
			limit: number;
			search: string;
			domain: string;
			apiKeyId: string;
			status: string;
			startDate: string;
			endDate: string;
		}) => [...queryKeys.emails.all, "sent", params] as const,
		received: () => [...queryKeys.emails.all, "received"] as const,
		mailboxes: () => [...queryKeys.emails.all, "mailboxes"] as const,
		detail: (id: string) => [...queryKeys.emails.all, "detail", id] as const,
	},
	domain: {
		all: ["domain"] as const,
		detail: (domainId: string) =>
			[...queryKeys.domain.all, "detail", domainId] as const,
		nameservers: (domainId: string) =>
			[...queryKeys.domain.all, "nameservers", domainId] as const,
		list: (params?: {
			page: number;
			limit: number;
			status: string;
			q: string;
		}) =>
			params
				? ([...queryKeys.domain.all, "list", params] as const)
				: ([...queryKeys.domain.all, "list"] as const),
	},
	workflows: {
		all: ["workflows"] as const,
		list: (orgId: string) =>
			[...queryKeys.workflows.all, "list", orgId] as const,
		detail: (id: string) => [...queryKeys.workflows.all, "detail", id] as const,
		events: () => [...queryKeys.workflows.all, "events"] as const,
		event: (id: string) => [...queryKeys.workflows.all, "event", id] as const,
		runs: (id: string, status?: string) =>
			[...queryKeys.workflows.all, "runs", id, status ?? "all"] as const,
		run: (id: string, enrollmentId: string) =>
			[...queryKeys.workflows.all, "run", id, enrollmentId] as const,
		metrics: (id: string, days: number) =>
			[...queryKeys.workflows.all, "metrics", id, days] as const,
	},
	campaigns: {
		all: ["campaigns"] as const,
		lists: (orgId: string) =>
			[...queryKeys.campaigns.all, "list", orgId] as const,
		list: (
			orgId: string,
			params: {
				page: number;
				limit: number;
				search: string;
				statuses: string[];
			},
		) => [...queryKeys.campaigns.lists(orgId), params] as const,
		detail: (id: string) => [...queryKeys.campaigns.all, "detail", id] as const,
		recipients: (id: string) =>
			[...queryKeys.campaigns.all, "recipients", id] as const,
	},
} as const;
