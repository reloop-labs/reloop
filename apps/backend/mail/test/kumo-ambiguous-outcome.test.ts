import { afterAll, describe, expect, test } from "bun:test";
import {
	isTransmissionOutcomeUnknown,
	KumoOutcomeUnknownError,
	MailErrors,
} from "../src/lib/errors";
import { KumomtaClient } from "../src/lib/kumomta-client";
import { recordTransmissionFailure } from "../src/routes/mail/send-email/steps/step-6-send-email";

type Handler = (req: Request) => Response | Promise<Response>;
let handler: Handler = () => new Response("{}");
const kumo = Bun.serve({ port: 0, fetch: (req) => handler(req) });
afterAll(() => kumo.stop(true));

const client = new KumomtaClient({
	baseUrl: `http://127.0.0.1:${kumo.port}`,
	timeoutMs: 200,
});

const message = {
	from: "me@mine.com",
	to: ["a@customer.org", "b@customer.org"],
	subject: "Hi",
	text: "Hi",
	maxAttachmentBytes: 1024,
	planId: "free",
};

async function sendError(): Promise<unknown> {
	return client.sendEmail(message).then(
		() => null,
		(error: unknown) => error,
	);
}

describe("KumoMTA inject outcome", () => {
	test("timeout after the request went out is unknown, not failed", async () => {
		handler = async () => {
			await Bun.sleep(1_000);
			return Response.json({ success_count: 2, fail_count: 0 });
		};
		const error = await sendError();
		expect(error).toBeInstanceOf(KumoOutcomeUnknownError);
	});

	test("partial acceptance is unknown: some recipients already have it", async () => {
		handler = () =>
			Response.json({
				success_count: 1,
				fail_count: 1,
				failed_recipients: ["b@customer.org"],
				errors: [],
			});
		const error = await sendError();
		expect(isTransmissionOutcomeUnknown(error)).toBe(true);
	});

	test("unreadable 2xx body is unknown", async () => {
		handler = () => new Response("not json", { status: 200 });
		expect(isTransmissionOutcomeUnknown(await sendError())).toBe(true);
	});

	test("nothing accepted is a definite failure", async () => {
		handler = () =>
			Response.json({
				success_count: 0,
				fail_count: 2,
				failed_recipients: ["a@customer.org", "b@customer.org"],
				errors: [],
			});
		const error = await sendError();
		expect(error).toMatchObject({ status: 500 });
		expect(isTransmissionOutcomeUnknown(error)).toBe(false);
	});

	test("non-2xx and refused connections are definite failures", async () => {
		handler = () => new Response("bad", { status: 503 });
		expect(isTransmissionOutcomeUnknown(await sendError())).toBe(false);

		const closed = new KumomtaClient({ baseUrl: "http://127.0.0.1:1" });
		const refused = await closed.sendEmail(message).catch((e: unknown) => e);
		expect(refused).toBeInstanceOf(Error);
		expect(isTransmissionOutcomeUnknown(refused)).toBe(false);
	});
});

describe("recordTransmissionFailure", () => {
	function fakeDeps() {
		const updates: Array<Record<string, unknown>> = [];
		const published: unknown[] = [];
		return {
			updates,
			published,
			deps: {
				updateLog: async (_id: string, set: Record<string, unknown>) => {
					updates.push(set);
				},
				publishFailed: async (event: unknown) => {
					published.push(event);
				},
			},
		};
	}

	test("unknown outcome keeps the row pending with its idempotency key", async () => {
		const { updates, published, deps } = fakeDeps();
		const thrown = await recordTransmissionFailure(
			new KumoOutcomeUnknownError("The operation timed out."),
			{ organizationId: "org_1", emailLogId: "eml_1" },
			deps,
		);

		expect(updates).toEqual([
			{
				errorMessage:
					"outcome_unknown: KumoMTA outcome unknown: The operation timed out.",
			},
		]);
		// No status change (stays pending), key not released, no email.failed.
		expect(updates[0]).not.toHaveProperty("status");
		expect(updates[0]).not.toHaveProperty("idempotencyKey");
		expect(published).toHaveLength(0);
		// The client-facing error keeps the marker so the controller keeps
		// credits and does not treat it as "nothing was sent".
		expect(thrown).toMatchObject({
			status: 502,
			message: "Email send status unknown",
		});
		expect(isTransmissionOutcomeUnknown(thrown)).toBe(true);
	});

	test("definite rejection marks failed, releases the key and notifies", async () => {
		const { updates, published, deps } = fakeDeps();
		const original = MailErrors.kumoMtaError(503, "unavailable");
		const thrown = await recordTransmissionFailure(
			original,
			{ organizationId: "org_1", emailLogId: "eml_1" },
			deps,
		);

		expect(thrown).toBe(original);
		expect(updates[0]).toMatchObject({
			status: "failed",
			idempotencyKey: null,
		});
		expect(published).toHaveLength(1);
	});
});
