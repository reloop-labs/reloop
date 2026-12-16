"use client";

import { useRouter } from "next/navigation";
import { useEffect } from "react";
import { DashboardContentSkeleton } from "#/features/dashboard/dashboard-content-skeleton";
import { RestrictedScreen } from "./restricted-screen";
import { useOrgRestriction } from "./use-org-restriction";

/** `/restricted`: only for restricted workspaces; everyone else goes home. */
export function RestrictedPage() {
	const router = useRouter();
	const { restricted, message, since, isPending } = useOrgRestriction();

	useEffect(() => {
		if (!isPending && !restricted) router.replace("/");
	}, [isPending, restricted, router]);

	if (!restricted) return <DashboardContentSkeleton />;
	return <RestrictedScreen message={message} since={since} />;
}
