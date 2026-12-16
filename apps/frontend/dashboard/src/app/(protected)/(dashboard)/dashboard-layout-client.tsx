"use client";

import { usePathname, useRouter } from "next/navigation";
import { useEffect } from "react";
import { useSessionQuery } from "#/features/auth/session-query";
import { DashboardContentSkeleton } from "#/features/dashboard/dashboard-content-skeleton";
import { DashboardShell } from "#/features/dashboard/dashboard-shell";
import { useActiveOrganization } from "#/features/dashboard/page-header/use-active-organization";
import { isCanvasEditorPath } from "#/features/dashboard/sidebar/use-sidebar-collapse";
import {
	isAllowedWhileRestricted,
	normalizeDashboardPath,
	RESTRICTED_PATH,
} from "#/features/restricted/restricted-paths";
import {
	RestrictedBanner,
	RestrictedScreen,
} from "#/features/restricted/restricted-screen";
import { useOrgRestriction } from "#/features/restricted/use-org-restriction";
import { useClaimPendingTemplateDraft } from "#/features/templates/hooks/use-claim-pending-template-draft";

export function DashboardLayoutClient({
	children,
}: {
	children: React.ReactNode;
}) {
	const router = useRouter();
	const pathname = normalizeDashboardPath(usePathname());
	const { data: session, isPending } = useSessionQuery();
	const { isMembershipReady, activeOrganization } = useActiveOrganization();
	const restriction = useOrgRestriction();

	const routeAllowed = isAllowedWhileRestricted(pathname);
	const blocked = restriction.restricted && !routeAllowed;
	// Canvas editors drop the header (no Help pill or user menu), so a blocked
	// editor route goes to the full restricted page instead of rendering inline.
	const redirectToRestricted = blocked && isCanvasEditorPath(pathname);

	// Keep shell (sidebar + header) mounted for the whole reload; only the main
	// panel shows a loader until session and workspace membership are ready.
	// The restriction check does not hold the page: content renders at once and
	// is swapped for the restricted screen when the answer says so (the send
	// gates refuse a restricted workspace server-side either way).
	const showContentSkeleton =
		isPending || !session || !isMembershipReady || redirectToRestricted;

	// An email saved from the public editor before sign-in becomes a template
	// as soon as there is a workspace to put it in.
	useClaimPendingTemplateDraft(
		!showContentSkeleton && !blocked && !!activeOrganization?.id,
	);

	useEffect(() => {
		if (redirectToRestricted) router.replace(RESTRICTED_PATH);
	}, [redirectToRestricted, router]);

	let content: React.ReactNode = children;
	if (showContentSkeleton) {
		content = <DashboardContentSkeleton />;
	} else if (blocked) {
		content = (
			<div className="min-h-0 flex-1 overflow-y-auto">
				<RestrictedScreen
					message={restriction.message}
					since={restriction.since}
				/>
			</div>
		);
	} else if (restriction.restricted && pathname !== RESTRICTED_PATH) {
		content = (
			<>
				<RestrictedBanner />
				{children}
			</>
		);
	}

	return <DashboardShell>{content}</DashboardShell>;
}
