/**
 * Throwaway rows for integration tests against the local Postgres
 * (`bun setup`). Each fixture gets its own organization and user, and
 * `cleanup()` deletes both; everything else cascades from them.
 */
import { createId } from "@paralleldrive/cuid2";
import { db } from "@reloop/db/client";
import type { AutomationGraph } from "@reloop/db/schema";
import * as schema from "@reloop/db/schema";
import { eq, sql } from "drizzle-orm";

export async function databaseAvailable(): Promise<boolean> {
	try {
		await db.execute(sql`select 1 from automation_step_run limit 1`);
		return true;
	} catch {
		return false;
	}
}

export type OrgFixture = {
	organizationId: string;
	userId: string;
	cleanup: () => Promise<void>;
};

export async function createOrgFixture(): Promise<OrgFixture> {
	const suffix = createId();
	const organizationId = `org_test_${suffix}`;
	const userId = `user_test_${suffix}`;
	await db.insert(schema.user).values({
		id: userId,
		name: "Workflow test",
		email: `workflow-test-${suffix}@example.test`,
	});
	await db.insert(schema.organization).values({
		id: organizationId,
		name: "Workflow test",
		slug: `workflow-test-${suffix}`,
		createdAt: new Date(),
	});
	return {
		organizationId,
		userId,
		cleanup: async () => {
			await db
				.delete(schema.organization)
				.where(eq(schema.organization.id, organizationId));
			await db.delete(schema.user).where(eq(schema.user.id, userId));
		},
	};
}

export const SEND_GRAPH: AutomationGraph = {
	nodes: [
		{
			id: "trigger",
			type: "trigger",
			position: { x: 0, y: 0 },
			data: { eventKey: "trigger.test" },
		},
		{
			id: "send-1",
			type: "send_email",
			position: { x: 0, y: 0 },
			data: { to: "{{contact.email}}", from: "a@example.test", subject: "Hi" },
		},
		{
			id: "wait",
			type: "delay",
			position: { x: 0, y: 0 },
			data: { amount: 1, unit: "days" },
		},
	],
	edges: [
		{ id: "e1", source: "trigger", target: "send-1" },
		{ id: "e2", source: "send-1", target: "wait" },
	],
};

export type AutomationFixture = {
	automation: typeof schema.automation.$inferSelect;
	versionId: string;
	contactId: string;
};

/** An active automation (published with `graph`) and one contact. */
export async function createAutomationFixture(
	org: OrgFixture,
	graph: AutomationGraph = SEND_GRAPH,
	reentry: "once" | "restart" | "parallel" = "once",
): Promise<AutomationFixture> {
	const [automation] = await db
		.insert(schema.automation)
		.values({
			organizationId: org.organizationId,
			userId: org.userId,
			name: "Test",
			status: "active",
			graph,
			triggerEvent: "trigger.test",
			reentry,
		})
		.returning();
	if (!automation) throw new Error("automation insert failed");
	const [version] = await db
		.insert(schema.automationVersion)
		.values({
			automationId: automation.id,
			version: 1,
			triggerEvent: "trigger.test",
			graph,
			createdByUserId: org.userId,
		})
		.returning();
	if (!version) throw new Error("version insert failed");
	const [updated] = await db
		.update(schema.automation)
		.set({ activeVersionId: version.id })
		.where(eq(schema.automation.id, automation.id))
		.returning();
	const [contact] = await db
		.insert(schema.contact)
		.values({
			organizationId: org.organizationId,
			userId: org.userId,
			email: `contact-${createId()}@example.test`,
		})
		.returning();
	if (!updated || !contact) throw new Error("fixture insert failed");
	return { automation: updated, versionId: version.id, contactId: contact.id };
}

/** An active enrollment with one pending step run on `nodeId`. */
export async function createRunFixture(
	org: OrgFixture,
	auto: AutomationFixture,
	nodeId = "send-1",
	nodeType = "send_email",
): Promise<{ enrollmentId: string; stepRunId: string }> {
	const [enrollment] = await db
		.insert(schema.automationEnrollment)
		.values({
			organizationId: org.organizationId,
			automationId: auto.automation.id,
			versionId: auto.versionId,
			contactId: auto.contactId,
			status: "active",
			currentNodeId: nodeId,
		})
		.returning();
	if (!enrollment) throw new Error("enrollment insert failed");
	const [step] = await db
		.insert(schema.automationStepRun)
		.values({
			enrollmentId: enrollment.id,
			organizationId: org.organizationId,
			nodeId,
			nodeType,
			status: "pending",
		})
		.returning();
	if (!step) throw new Error("step insert failed");
	return { enrollmentId: enrollment.id, stepRunId: step.id };
}
