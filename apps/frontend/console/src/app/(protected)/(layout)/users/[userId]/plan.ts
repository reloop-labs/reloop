import type { UserOrganization } from "./types";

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

/** Pro or above; every other org gets a "To Pro" convert button. */
export function isProPlan(planId: UserOrganization["planId"]): boolean {
	return (
		planId === "individual" || planId === "startup" || planId === "enterprise"
	);
}
