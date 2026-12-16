import type { Deferral, EmailEvent } from "./types";

/**
 * Latest deferral while the email is still in flight: the recipient's
 * server answered with a temporary error and KumoMTA is retrying.
 */
export function findDeferral(
	status: string | undefined,
	errorMessage: string | null | undefined,
	emailEvents: EmailEvent[] | undefined,
): Deferral | null {
	const normalized = status?.toLowerCase();
	if (errorMessage || (normalized !== "sent" && normalized !== "pending")) {
		return null;
	}
	const events = [...(emailEvents ?? [])].sort(
		(a, b) => new Date(a.createdAt).getTime() - new Date(b.createdAt).getTime(),
	);
	const latest = events[events.length - 1];
	if (latest?.type !== "deferred") return null;
	const meta = (latest.metadata ?? {}) as {
		response?: { code?: number | null; content?: string | null } | null;
	};
	return {
		at: new Date(latest.createdAt),
		response: [meta.response?.code, meta.response?.content]
			.filter(Boolean)
			.join(" "),
		attempts: events.filter((e) => e.type === "deferred").length,
	};
}
