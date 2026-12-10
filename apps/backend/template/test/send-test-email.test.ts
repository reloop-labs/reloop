import { afterEach, beforeEach, describe, expect, mock, test } from "bun:test";
import { templateModel } from "@be/template/model/template.model";
import { templateVersionModel } from "@be/template/model/template-version.model";
import {
	API_KEY_ID_HEADER,
	sendTestEmail,
	testSendDeps,
} from "@be/template/routes/template/test-template/test-template.controllers";
import type { CounterStore } from "@be/template/utils/rate-limit";
import {
	INTERNAL_ORG_ID_HEADER,
	INTERNAL_SECRET_HEADER,
	INTERNAL_USER_ID_HEADER,
} from "@reloop/auth/middleware";

function memoryCounterStore(): CounterStore {
	const counts = new Map<string, number>();
	return {
		async increment(key) {
			const next = (counts.get(key) ?? 0) + 1;
			counts.set(key, next);
			return next;
		},
		async expire() {
			return 1;
		},
	};
}

function mockTemplate() {
	templateModel.findByIdAndOrg = mock(async () => ({
		id: "tpl_123",
		organizationId: "org_abc",
		fromEmail: "Team <team@verified.com>",
		subject: "Hi",
		createdByUserId: "usr_xyz",
		variables: [],
	})) as unknown as typeof templateModel.findByIdAndOrg;
}

describe("sendTestEmail controller", () => {
	const originalFetch = globalThis.fetch;
	let lastFetchUrl = "";
	let lastFetchOptions: RequestInit | undefined;

	beforeEach(() => {
		lastFetchUrl = "";
		lastFetchOptions = undefined;
		testSendDeps.rateLimitStore = memoryCounterStore();
		testSendDeps.loadApiKeyScope = async () => ({
			restricted: false,
			entries: [],
		});
	});

	afterEach(() => {
		globalThis.fetch = originalFetch;
	});

	test("sends test email via Mail service using user credits and template fromEmail", async () => {
		templateModel.findByIdAndOrg = mock(async () => ({
			id: "tpl_123",
			organizationId: "org_abc",
			name: "Welcome Email",
			fromEmail: "team@verified.com",
			subject: "Hello {{{FIRST_NAME}}}",
			replyTo: "reply@verified.com",
			createdByUserId: "usr_xyz",
			variables: [],
		})) as any;

		templateVersionModel.getLatestVersion = mock(async () => ({
			id: "ver_1",
			renderedHtml: "<p>Welcome {{{FIRST_NAME}}} to {{{COMPANY}}}</p>",
		})) as any;

		globalThis.fetch = mock(
			async (url: string | URL | Request, init?: RequestInit) => {
				lastFetchUrl = String(url);
				lastFetchOptions = init;
				return new Response(
					JSON.stringify({ id: "log_1", messageId: "msg_1" }),
					{
						status: 200,
						headers: { "Content-Type": "application/json" },
					},
				);
			},
		) as any;

		const result = await sendTestEmail({
			templateId: "tpl_123",
			organizationId: "org_abc",
			userId: "usr_operator",
			to: "test@recipient.com",
			variables: { COMPANY: "Acme Corp" },
		});

		expect(result).toEqual({ success: true });
		expect(lastFetchUrl).toContain("/api/mail/v1/send");

		const headers = lastFetchOptions?.headers as Record<string, string>;
		expect(headers[INTERNAL_ORG_ID_HEADER]).toBe("org_abc");
		expect(headers[INTERNAL_USER_ID_HEADER]).toBe("usr_operator");
		expect(headers[INTERNAL_SECRET_HEADER]).toBeDefined();

		const body = JSON.parse(lastFetchOptions?.body as string);
		expect(body.from).toBe("team@verified.com");
		expect(body.to).toBe("test@recipient.com");
		expect(body.subject).toBe("Hello John");
		expect(body.html).toBe("<p>Welcome John to Acme Corp</p>");
		expect(body.reply_to).toBe("reply@verified.com");
		expect(body.tags).toEqual([
			{ name: "template", value: "tpl_123" },
			{ name: "test", value: "true" },
		]);
	});

	test("HTML-escapes variable values in the body but not the subject", async () => {
		templateModel.findByIdAndOrg = mock(async () => ({
			id: "tpl_123",
			organizationId: "org_abc",
			fromEmail: "team@verified.com",
			subject: "Hi {{{COMPANY}}}",
			createdByUserId: "usr_xyz",
			variables: [],
		})) as any;

		templateVersionModel.getLatestVersion = mock(async () => ({
			id: "ver_1",
			renderedHtml: "<p>{{{COMPANY}}}</p>",
		})) as any;

		globalThis.fetch = mock(
			async (url: string | URL | Request, init?: RequestInit) => {
				lastFetchUrl = String(url);
				lastFetchOptions = init;
				return new Response(JSON.stringify({ id: "log_1" }), {
					status: 200,
					headers: { "Content-Type": "application/json" },
				});
			},
		) as any;

		await sendTestEmail({
			templateId: "tpl_123",
			organizationId: "org_abc",
			to: "test@recipient.com",
			variables: { COMPANY: '<a href="https://evil.example">Tom & Co</a>' },
		});

		const body = JSON.parse(lastFetchOptions?.body as string);
		expect(body.html).toBe(
			"<p>&lt;a href=&quot;https://evil.example&quot;&gt;Tom &amp; Co&lt;/a&gt;</p>",
		);
		expect(body.subject).toBe('Hi <a href="https://evil.example">Tom & Co</a>');
	});

	test("surfaces error when Mail service rejects (e.g. insufficient credits or unverified domain)", async () => {
		templateModel.findByIdAndOrg = mock(async () => ({
			id: "tpl_123",
			organizationId: "org_abc",
			fromEmail: "team@unverified.com",
			createdByUserId: "usr_xyz",
		})) as any;

		globalThis.fetch = mock(async () => {
			return new Response(
				JSON.stringify({
					message: "Failed to send email",
					why: "Domain unverified.com is not verified for this organization",
				}),
				{
					status: 400,
					headers: { "Content-Type": "application/json" },
				},
			);
		}) as any;

		let thrownError: any = null;
		try {
			await sendTestEmail({
				templateId: "tpl_123",
				organizationId: "org_abc",
				to: "test@recipient.com",
				html: "<p>Test</p>",
				variables: {},
			});
		} catch (err) {
			thrownError = err;
		}

		expect(thrownError).toBeDefined();
		expect(thrownError.message).toBe("Failed to send test email");
		expect(thrownError.why).toBe(
			"Domain unverified.com is not verified for this organization",
		);
	});

	test("throws error if fromEmail is missing on both template and parameters", async () => {
		templateModel.findByIdAndOrg = mock(async () => ({
			id: "tpl_123",
			organizationId: "org_abc",
			fromEmail: null,
			createdByUserId: "usr_xyz",
		})) as any;

		let thrownError: any = null;
		try {
			await sendTestEmail({
				templateId: "tpl_123",
				organizationId: "org_abc",
				to: "test@recipient.com",
				html: "<p>Test</p>",
				variables: {},
			});
		} catch (err) {
			thrownError = err;
		}

		expect(thrownError).toBeDefined();
		expect(thrownError.message).toBe("Failed to send test email");
		expect(thrownError.why).toBe(
			"Sender email is required to send a test email. Configure it in template details.",
		);
	});

	test("refuses a restricted API key sending from an address outside its scope", async () => {
		mockTemplate();
		testSendDeps.loadApiKeyScope = async () => ({
			restricted: true,
			entries: [{ domain: "other.com", email: null, domainDeleted: false }],
		});
		const fetchMock = mock(async () => new Response("{}"));
		globalThis.fetch = fetchMock as unknown as typeof fetch;

		let thrown: { status?: number } | null = null;
		try {
			await sendTestEmail({
				templateId: "tpl_123",
				organizationId: "org_abc",
				authType: "apikey",
				apiKeyId: "key_1",
				to: "victim@example.com",
				html: "<p>phish</p>",
				variables: {},
			});
		} catch (err) {
			thrown = err as { status?: number };
		}
		expect(thrown?.status).toBe(403);
		expect(fetchMock).not.toHaveBeenCalled();
	});

	test("forwards the caller's API key id to mail when the key is in scope", async () => {
		mockTemplate();
		testSendDeps.loadApiKeyScope = async () => ({
			restricted: true,
			entries: [{ domain: "verified.com", email: null, domainDeleted: false }],
		});
		globalThis.fetch = mock(async (_url: unknown, init?: RequestInit) => {
			lastFetchOptions = init;
			return new Response(JSON.stringify({ id: "log_1" }), { status: 200 });
		}) as unknown as typeof fetch;

		await sendTestEmail({
			templateId: "tpl_123",
			organizationId: "org_abc",
			authType: "apikey",
			apiKeyId: "key_1",
			to: "a@example.com",
			html: "<p>x</p>",
			variables: {},
		});
		const headers = lastFetchOptions?.headers as Record<string, string>;
		expect(headers[API_KEY_ID_HEADER]).toBe("key_1");
	});

	test("does not send an API key header for dashboard sessions", async () => {
		mockTemplate();
		globalThis.fetch = mock(async (_url: unknown, init?: RequestInit) => {
			lastFetchOptions = init;
			return new Response(JSON.stringify({ id: "log_1" }), { status: 200 });
		}) as unknown as typeof fetch;

		await sendTestEmail({
			templateId: "tpl_123",
			organizationId: "org_abc",
			authType: "session",
			to: "a@example.com",
			html: "<p>x</p>",
			variables: {},
		});
		const headers = lastFetchOptions?.headers as Record<string, string>;
		expect(headers[API_KEY_ID_HEADER]).toBeUndefined();
	});

	test("rate-limits test sends per organization", async () => {
		mockTemplate();
		process.env.TEMPLATE_TEST_SEND_ORG_MAX = "2";
		globalThis.fetch = mock(
			async () =>
				new Response(JSON.stringify({ id: "log_1" }), { status: 200 }),
		) as unknown as typeof fetch;
		const send = () =>
			sendTestEmail({
				templateId: "tpl_123",
				organizationId: "org_rl",
				to: "a@example.com",
				html: "<p>x</p>",
				variables: {},
			});
		try {
			await send();
			await send();
			let thrown: { status?: number } | null = null;
			try {
				await send();
			} catch (err) {
				thrown = err as { status?: number };
			}
			expect(thrown?.status).toBe(429);
			expect(globalThis.fetch).toHaveBeenCalledTimes(2);
		} finally {
			delete process.env.TEMPLATE_TEST_SEND_ORG_MAX;
		}
	});

	test("fails closed when the rate limiter is unreachable", async () => {
		mockTemplate();
		testSendDeps.rateLimitStore = {
			increment: async () => {
				throw new Error("redis down");
			},
			expire: async () => 0,
		};
		let thrown: { status?: number } | null = null;
		try {
			await sendTestEmail({
				templateId: "tpl_123",
				organizationId: "org_abc",
				to: "a@example.com",
				html: "<p>x</p>",
				variables: {},
			});
		} catch (err) {
			thrown = err as { status?: number };
		}
		expect(thrown?.status).toBe(503);
	});
});
