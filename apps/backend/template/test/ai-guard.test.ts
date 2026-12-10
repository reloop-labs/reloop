import { afterEach, describe, expect, mock, test } from "bun:test";
import {
	imageFetchDeps,
	loadImageParts,
	sniffImageType,
} from "@be/template/routes/template/ai/ai.controllers";
import {
	AI_LIMITS,
	aiGuardDeps,
	assertAgentInputSize,
	enforceAiRateLimits,
	resolveAllowedModel,
} from "@be/template/routes/template/ai/ai-guard";
import { templateConfig } from "@be/template/template.config";
import type { CounterStore } from "@be/template/utils/rate-limit";
import { requestPinned } from "@reloop/webhook-delivery";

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

const PNG = new Uint8Array([
	0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0,
]);

function pinnedResponse(status: number, body: Uint8Array, contentType: string) {
	return {
		status,
		headers: { "content-type": contentType },
		body: "",
		bodyBuffer: Buffer.from(body),
		durationMs: 1,
		resolved: { pinnedIp: "1.1.1.1", family: 4 as const },
	};
}

describe("resolveAllowedModel", () => {
	test("uses the default when no model is requested", () => {
		expect(resolveAllowedModel(undefined)).toBeUndefined();
		expect(resolveAllowedModel("  ")).toBeUndefined();
	});

	test("accepts the configured models", () => {
		expect(resolveAllowedModel(templateConfig.OPENROUTER_MODEL)).toBe(
			templateConfig.OPENROUTER_MODEL,
		);
	});

	test("rejects arbitrary caller-chosen models", () => {
		for (const model of [
			"anthropic/claude-opus-4",
			"openai/gpt-5",
			"openrouter:x-ai/grok-4",
			"ollama:llama3:70b",
		]) {
			expect(() => resolveAllowedModel(model)).toThrow();
		}
	});

	test("operators can extend the list with AI_ALLOWED_MODELS", () => {
		process.env.AI_ALLOWED_MODELS = "openai/gpt-4o-mini, google/gemini-flash";
		try {
			expect(resolveAllowedModel("google/gemini-flash")).toBe(
				"google/gemini-flash",
			);
		} finally {
			delete process.env.AI_ALLOWED_MODELS;
		}
	});
});

describe("assertAgentInputSize", () => {
	test("accepts a normal request", () => {
		expect(() =>
			assertAgentInputSize({
				messages: [{ content: "A welcome email" }],
				editorSnapshot: { renderedHtmlSnippet: "<p>hi</p>" },
			}),
		).not.toThrow();
	});

	test("rejects an oversized editor snapshot", () => {
		expect(() =>
			assertAgentInputSize({
				messages: [{ content: "x" }],
				editorSnapshot: {
					contentJson: "x".repeat(AI_LIMITS.maxSnapshotChars + 1),
				},
			}),
		).toThrow();
	});

	test("rejects too much prompt material in total", () => {
		const messages = Array.from({ length: 10 }, () => ({
			content: "x".repeat(AI_LIMITS.maxPromptChars),
		}));
		expect(() => assertAgentInputSize({ messages })).toThrow();
	});
});

describe("enforceAiRateLimits", () => {
	afterEach(() => {
		delete process.env.TEMPLATE_AI_USER_MAX;
		delete process.env.TEMPLATE_AI_ORG_MAX;
	});

	test("limits each user", async () => {
		aiGuardDeps.rateLimitStore = memoryCounterStore();
		process.env.TEMPLATE_AI_USER_MAX = "2";
		await enforceAiRateLimits("org_1", "usr_1");
		await enforceAiRateLimits("org_1", "usr_1");
		await expect(enforceAiRateLimits("org_1", "usr_1")).rejects.toMatchObject({
			status: 429,
		});
		// Another user in the same org still has quota.
		await enforceAiRateLimits("org_1", "usr_2");
	});

	test("limits the organization across users", async () => {
		aiGuardDeps.rateLimitStore = memoryCounterStore();
		process.env.TEMPLATE_AI_ORG_MAX = "2";
		await enforceAiRateLimits("org_2", "usr_a");
		await enforceAiRateLimits("org_2", "usr_b");
		await expect(enforceAiRateLimits("org_2", "usr_c")).rejects.toMatchObject({
			status: 429,
		});
	});

	test("fails closed when Redis is down", async () => {
		aiGuardDeps.rateLimitStore = {
			increment: async () => {
				throw new Error("down");
			},
			expire: async () => 0,
		};
		await expect(enforceAiRateLimits("org_3", "usr_1")).rejects.toMatchObject({
			status: 503,
		});
	});
});

describe("loadImageParts (vision attachments)", () => {
	const original = imageFetchDeps.request;
	afterEach(() => {
		imageFetchDeps.request = original;
	});

	test("goes through the shared SSRF guard by default", () => {
		expect(imageFetchDeps.request).toBe(requestPinned);
	});

	test("never reaches internal addresses", async () => {
		const globalFetch = mock(async () => new Response(PNG));
		const saved = globalThis.fetch;
		globalThis.fetch = globalFetch as unknown as typeof fetch;
		try {
			const parts = await loadImageParts([
				{ url: "http://169.254.169.254/latest/meta-data/" },
				{ url: "https://127.0.0.1/admin.png" },
				{ url: "https://10.0.0.5/logo.png" },
			]);
			expect(parts).toEqual([]);
			expect(globalFetch).not.toHaveBeenCalled();
		} finally {
			globalThis.fetch = saved;
		}
	});

	test("caps the response size and asks for no redirects", async () => {
		const calls: Parameters<typeof requestPinned>[0][] = [];
		imageFetchDeps.request = (async (input) => {
			calls.push(input);
			return pinnedResponse(200, PNG, "image/png");
		}) as typeof requestPinned;
		const parts = await loadImageParts([{ url: "https://cdn.example/a.png" }]);
		expect(parts).toHaveLength(1);
		expect(parts[0]?.mediaType).toBe("image/png");
		expect(calls[0]?.maxBytes).toBe(AI_LIMITS.maxImageBytes);
		expect(calls[0]?.allowHttp).toBeUndefined();
		expect(calls[0]?.allowPrivate).toBeUndefined();
	});

	test("drops non-image bodies even when labelled as images", async () => {
		imageFetchDeps.request = (async () =>
			pinnedResponse(
				200,
				new TextEncoder().encode('{"secret":"x"}'),
				"image/png",
			)) as typeof requestPinned;
		expect(
			await loadImageParts([{ url: "https://cdn.example/a.png" }]),
		).toEqual([]);
	});

	test("drops redirects and errors", async () => {
		imageFetchDeps.request = (async () =>
			pinnedResponse(302, PNG, "image/png")) as typeof requestPinned;
		expect(
			await loadImageParts([{ url: "https://cdn.example/a.png" }]),
		).toEqual([]);
	});

	test("sniffs the supported image types", () => {
		expect(sniffImageType(PNG)).toBe("image/png");
		expect(sniffImageType(new Uint8Array([0xff, 0xd8, 0xff, 0xe0]))).toBe(
			"image/jpeg",
		);
		expect(sniffImageType(new TextEncoder().encode("<svg"))).toBeNull();
	});
});
