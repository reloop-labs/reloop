/**
 * Safety nets for the automation engine. Graph validation already refuses
 * loops; these stop a run that slips past it (an old published version, a
 * bug) from mailing a contact without end.
 */

/**
 * Step runs one enrollment may create. A valid graph has at most
 * MAX_GRAPH_NODES (100) steps on any path, so only a loop can reach this.
 */
export const MAX_STEPS_PER_ENROLLMENT = 250;

/**
 * Emails one automation may send one contact within SEND_CAP_WINDOW_MS,
 * across all of the contact's runs. Windowed rather than lifetime because
 * `parallel` / `restart` re-entry legitimately sends again per event.
 */
export const MAX_SENDS_PER_CONTACT_PER_AUTOMATION = 50;
export const SEND_CAP_WINDOW_MS = 24 * 60 * 60 * 1000;

/** A step still `running` after this was orphaned by a crashed worker. */
export const STALE_RUNNING_STEP_MS = 15 * 60 * 1000;

/** A due `pending` step older than this with no job gets re-queued. */
export const DUE_STEP_GRACE_MS = 2 * 60 * 1000;

/** Upper bound on the mail call, so a step can never outlive the stale window. */
export const MAIL_SEND_TIMEOUT_MS = 60 * 1000;

/** Deterministic per step run, so a retried or re-run step replays the send. */
export function automationSendIdempotencyKey(
	enrollmentId: string,
	stepRunId: string,
): string {
	return `automation:${enrollmentId}:${stepRunId}`;
}
