/**
 * Audit rows written by the platform itself (automatic abuse restrictions)
 * have no actor; the admin API reports them as `actorUserId: "system"`.
 */
export const SYSTEM_ACTOR_ID = "system";
export const SYSTEM_ACTOR_LABEL = "System (auto)";

export function isSystemActor(actorUserId: string | null | undefined): boolean {
	return actorUserId === SYSTEM_ACTOR_ID;
}
