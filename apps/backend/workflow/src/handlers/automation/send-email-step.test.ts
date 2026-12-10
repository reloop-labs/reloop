import { describe, expect, test } from "bun:test";
import { sendAutomationEmail } from "./send-email-step";

describe("sendAutomationEmail", () => {
	test("sends the step's Idempotency-Key and a timeout to the mail API", async () => {
		const calls: RequestInit[] = [];
		await sendAutomationEmail(
			{
				organizationId: "org_1",
				userId: "user_1",
				contact: { email: "c@example.test" },
				nodeData: { templateId: "tpl_1" },
				tags: [],
				idempotencyKey: "automation:enr_1:astep_1",
			},
			{
				resolve: async () => ({
					to: "c@example.test",
					from: "a@example.test",
					subject: "Hi",
					templateId: "tpl_1",
					templateName: null,
					html: null,
				}),
				fetch: async (_url, init) => {
					calls.push(init);
					return Response.json({ id: "em_1" });
				},
			},
		);
		const headers = calls[0]?.headers as Record<string, string>;
		expect(headers["idempotency-key"]).toBe("automation:enr_1:astep_1");
		expect(calls[0]?.signal).toBeInstanceOf(AbortSignal);
	});
});
