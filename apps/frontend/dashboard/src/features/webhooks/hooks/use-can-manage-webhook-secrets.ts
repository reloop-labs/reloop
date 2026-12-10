import { useOrgPermissions } from "#/features/settings/use-org-permissions";

/**
 * Owner/admin gate for webhook secret and signed-event actions (reveal,
 * rotate, send test event, replay). Fails closed while the role is loading;
 * the server enforces the same rule and answers 403 otherwise.
 */
export function useCanManageWebhookSecrets(): {
	canManage: boolean;
	isPending: boolean;
} {
	const { isOrgAdmin, isPending } = useOrgPermissions();
	return { canManage: isOrgAdmin, isPending };
}
