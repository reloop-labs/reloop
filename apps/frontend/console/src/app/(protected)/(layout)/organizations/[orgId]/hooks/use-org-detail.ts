import { adminGet } from "@fe/console/lib/admin-api";
import { useMemo } from "react";
import useSWR, { type SWRResponse } from "swr";
import { type OrgDetail, TABS } from "../types";

/** Loads the organization hub payload; every tab reads from this one request. */
export function useOrgDetail(
	orgId: string | undefined,
): SWRResponse<OrgDetail> {
	return useSWR<OrgDetail>(orgId ? `/organizations/${orgId}` : null, () =>
		adminGet<OrgDetail>(`/organizations/${orgId}`),
	);
}

export type OrgTab = {
	id: (typeof TABS)[number]["id"];
	label: string;
	count?: number;
};

/**
 * Tab list with per-tab counts once the organization has loaded.
 * `openAbuseEvents` comes from the abuse queue (not the hub payload).
 */
export function useOrgTabs(
	data: OrgDetail | undefined,
	openAbuseEvents?: number,
): OrgTab[] {
	return useMemo(() => {
		if (!data) return TABS.map((t) => ({ ...t }));
		const counts: Record<string, number> = {
			members: data.counts.members,
			domains: data.counts.domains,
			"api-keys": data.counts.apiKeys,
			templates: data.counts.templates,
			emails: data.counts.emails,
			webhooks: data.counts.webhooks,
			support: data.counts.supportThreads,
			audit: data.recentAudit.length,
		};
		if (openAbuseEvents) counts.abuse = openAbuseEvents;
		return TABS.map((t) => ({
			id: t.id,
			label: t.label,
			count: counts[t.id],
		}));
	}, [data, openAbuseEvents]);
}
