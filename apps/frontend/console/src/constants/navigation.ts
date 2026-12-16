export type NavShortcut = {
	/** Display label, e.g. "G O". */
	label: string;
	/** Key pressed after G. */
	key: string;
};

export type NavItem = {
	href: string;
	label: string;
	iconName: string;
	description?: string;
	/** Two-key "G x" navigation shortcut. */
	shortcut?: NavShortcut;
};

export type NavGroup = {
	label: string;
	items: NavItem[];
};

function g(key: string): NavShortcut {
	return { label: `G ${key.toUpperCase()}`, key };
}

/**
 * Primary console nav, grouped like the dashboard sidebar sections.
 * Domain / credit ledgers also live inside org hubs; the platform-wide
 * routes are listed here for triage.
 */
export const ADMIN_NAV_GROUPS: NavGroup[] = [
	{
		label: "Operate",
		items: [
			{
				href: "/",
				label: "Sending today",
				iconName: "home",
				description: "Who is sending email, busiest first",
				shortcut: g("h"),
			},
			{
				href: "/metrics",
				label: "Metrics",
				iconName: "graph-up",
				description: "Growth, abuse, billing and health",
				shortcut: g("m"),
			},
		],
	},
	{
		label: "Trust & Safety",
		items: [
			{
				href: "/abuse",
				label: "Abuse queue",
				iconName: "alert-octagon",
				description: "Phishing & scam review",
				shortcut: g("q"),
			},
			{
				href: "/suspects",
				label: "Suspects",
				iconName: "shield-check",
				description: "Spam & scam review",
				shortcut: g("x"),
			},
			{
				href: "/domains",
				label: "Domains",
				iconName: "globe",
				description: "Platform-wide sending domains",
				shortcut: g("d"),
			},
		],
	},
	{
		label: "Messaging",
		items: [
			{
				href: "/emails",
				label: "Emails",
				iconName: "mail-single",
				description: "Sent emails across orgs",
				shortcut: g("e"),
			},
			{
				href: "/inbound",
				label: "Received",
				iconName: "mail-receive",
				description: "Inbound mail across orgs",
				shortcut: g("r"),
			},
			{
				href: "/suppressions",
				label: "Suppressions",
				iconName: "slash",
				description: "Suppressed addresses across orgs",
				shortcut: g("p"),
			},
		],
	},
	{
		label: "Customers",
		items: [
			{
				href: "/organizations",
				label: "Organizations",
				iconName: "modules",
				description: "Full org hubs",
				shortcut: g("o"),
			},
			{
				href: "/users",
				label: "Users",
				iconName: "users",
				description: "People across platform",
				shortcut: g("u"),
			},
			{
				href: "/support",
				label: "Support",
				iconName: "comment-text",
				description: "Live customer inbox",
				shortcut: g("s"),
			},
			{
				href: "/startups",
				label: "Startups",
				iconName: "rocket",
				description: "$1k credit applications",
				shortcut: g("t"),
			},
			{
				href: "/credits",
				label: "Credits",
				iconName: "billing-custom",
				description: "Credit ledger across orgs",
				shortcut: g("c"),
			},
		],
	},
	{
		label: "Infrastructure",
		items: [
			{
				href: "/sending-ips",
				label: "Sending IPs",
				iconName: "dedicated-ip",
				description: "Inventory and org assignment",
				shortcut: g("i"),
			},
			{
				href: "/audit",
				label: "Audit",
				iconName: "logs",
				description: "Admin action history",
				shortcut: g("a"),
			},
		],
	},
];

/** Flat list for palette / active matching */
export const ADMIN_NAV: NavItem[] = ADMIN_NAV_GROUPS.flatMap(
	(grp) => grp.items,
);

/** "G x" key → route. */
export const NAV_SHORTCUT_ROUTES: Record<string, string> = Object.fromEntries(
	ADMIN_NAV.flatMap((item) =>
		item.shortcut ? [[item.shortcut.key, item.href]] : [],
	),
);

/**
 * Router basePath is /console. `usePathname` normally omits it, but strip it
 * defensively (as the dashboard does for /dashboard) before matching.
 */
export function stripBasePath(pathname: string | null): string {
	if (!pathname) return "/";
	return pathname.replace(/^\/console(?=\/|$)/, "") || "/";
}

export function isNavActive(pathname: string, href: string): boolean {
	return href === "/"
		? pathname === "/"
		: pathname === href || pathname.startsWith(`${href}/`);
}

export function getActiveNavHref(pathname: string): string | null {
	// Longest match wins so nested routes highlight their own section.
	let best: string | null = null;
	for (const item of ADMIN_NAV) {
		if (isNavActive(pathname, item.href)) {
			if (!best || item.href.length > best.length) best = item.href;
		}
	}
	return best;
}
