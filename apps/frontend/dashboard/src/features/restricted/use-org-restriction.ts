import { useQuery } from "@tanstack/react-query";
import axios from "axios";
import { useSessionQuery } from "#/features/auth/session-query";
import { useActiveOrganization } from "#/features/dashboard/page-header/use-active-organization";
import { queryKeys } from "#/lib/query-keys";

export type OrgRestrictionResponse = {
	restricted: boolean;
	message: string | null;
	since: string | null;
};

export type OrgRestriction = {
	/** True only when the API answered and said the workspace is restricted. */
	restricted: boolean;
	message: string | null;
	since: string | null;
	/** First load still in flight (no answer and no error yet). */
	isPending: boolean;
};

const REFRESH_MS = 60_000;
// Fail open quickly: a slow or missing endpoint must not hold the dashboard.
const REQUEST_TIMEOUT_MS = 4_000;

async function fetchOrgRestriction(): Promise<OrgRestrictionResponse> {
	const { data } = await axios.get<OrgRestrictionResponse>(
		"/api/admin/v1/support/restriction",
		{ withCredentials: true, timeout: REQUEST_TIMEOUT_MS },
	);
	return {
		restricted: data?.restricted === true,
		message: typeof data?.message === "string" ? data.message : null,
		since: typeof data?.since === "string" ? data.since : null,
	};
}

/**
 * Whether the active workspace is restricted (sending paused for abuse).
 * Errors never block: the client fails open and the server still refuses
 * to send for a restricted workspace.
 */
export function useOrgRestriction(): OrgRestriction {
	const { data: session } = useSessionQuery();
	const { activeOrganizationId, isMembershipReady } = useActiveOrganization();
	// Wait for membership so the org id in the key is settled (one request).
	const enabled = !!session && isMembershipReady;

	const { data, isError, isPending } = useQuery({
		queryKey: queryKeys.support.restriction(activeOrganizationId),
		queryFn: fetchOrgRestriction,
		enabled,
		// No retries: the 60s refresh covers blips and errors must not hold
		// blocked routes on a skeleton.
		retry: false,
		staleTime: 30_000,
		refetchInterval: REFRESH_MS,
		refetchOnWindowFocus: true,
	});

	const restricted = !isError && data?.restricted === true;

	return {
		restricted,
		message: restricted ? (data?.message ?? null) : null,
		since: restricted ? (data?.since ?? null) : null,
		isPending: enabled && isPending && !isError,
	};
}
