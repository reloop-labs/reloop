/**
 * Guard rails for the AI routes. They spend the server's paid LLM keys, so:
 * the model is picked from a server-side allow-list, the system prompt is
 * always ours, input and output sizes are capped, and every call is metered
 * per organization and per user.
 */
import { TemplateErrors } from "@be/template/error/template.error";
import { templateConfig } from "@be/template/template.config";
import {
	type CounterStore,
	enforceRateLimits,
	envInt,
} from "@be/template/utils/rate-limit";
import { redis } from "@be/template/utils/redis";

export const AI_LIMITS = {
	/** `/v1/ai` prompt, and each agent chat message. */
	maxPromptChars: 8_000,
	maxMessages: 20,
	/** Everything the client sends that ends up in the prompt, combined. */
	maxTotalInputChars: 60_000,
	maxSnapshotChars: 50_000,
	maxAttachmentUrlChars: 2_048,
	maxOutputTokens: 8_000,
	/** Reference images: bytes per image and accepted types. */
	maxImageBytes: 5 * 1024 * 1024,
	imageTypes: ["image/png", "image/jpeg", "image/gif", "image/webp"],
	imageFetchTimeoutMs: 10_000,
} as const;

/**
 * Models a caller may request. Defaults to the models this server is
 * configured to use; operators can add more with AI_ALLOWED_MODELS
 * (comma-separated).
 */
export function allowedAiModels(): Set<string> {
	const configured = [
		templateConfig.OPENROUTER_MODEL,
		templateConfig.GEMMA_MODEL,
		templateConfig.VISION_MODEL,
		process.env.OPENAI_VISION_MODEL || "gpt-4o-mini",
		...(process.env.AI_ALLOWED_MODELS ?? "").split(","),
	];
	return new Set(
		configured.map((m) => m.trim().toLowerCase()).filter((m) => m.length > 0),
	);
}

/** Returns the requested model if allowed, undefined for "use the default". */
export function resolveAllowedModel(model?: string): string | undefined {
	const trimmed = model?.trim();
	if (!trimmed) return undefined;
	if (!allowedAiModels().has(trimmed.toLowerCase())) {
		throw TemplateErrors.aiModelNotAllowed(trimmed.slice(0, 100));
	}
	return trimmed;
}

type AgentInput = {
	messages: { content: string }[];
	editorSnapshot?: {
		subject?: string | null;
		previewText?: string | null;
		variables?: unknown;
		renderedHtmlSnippet?: string | null;
		contentJson?: string | null;
	};
	attachments?: { url: string; name: string; mime: string }[];
	executePlan?: {
		summary: string;
		steps: { title: string; detail?: string }[];
	};
};

/** Rejects agent requests whose combined prompt material is too large. */
export function assertAgentInputSize(input: AgentInput): void {
	const snap = input.editorSnapshot;
	const snapshotChars =
		(snap?.subject?.length ?? 0) +
		(snap?.previewText?.length ?? 0) +
		(snap?.renderedHtmlSnippet?.length ?? 0) +
		(snap?.contentJson?.length ?? 0) +
		(snap?.variables === undefined
			? 0
			: (JSON.stringify(snap.variables)?.length ?? 0));
	if (snapshotChars > AI_LIMITS.maxSnapshotChars) {
		throw TemplateErrors.aiInputTooLarge(
			`The editor snapshot is ${snapshotChars} characters; the limit is ${AI_LIMITS.maxSnapshotChars}.`,
		);
	}
	const plan = input.executePlan;
	const planChars = plan
		? plan.summary.length +
			plan.steps.reduce(
				(n, s) => n + s.title.length + (s.detail?.length ?? 0),
				0,
			)
		: 0;
	const attachmentChars = (input.attachments ?? []).reduce(
		(n, a) => n + a.url.length + a.name.length + a.mime.length,
		0,
	);
	const total =
		input.messages.reduce((n, m) => n + m.content.length, 0) +
		snapshotChars +
		planChars +
		attachmentChars;
	if (total > AI_LIMITS.maxTotalInputChars) {
		throw TemplateErrors.aiInputTooLarge(
			`The request carries ${total} characters of prompt material; the limit is ${AI_LIMITS.maxTotalInputChars}.`,
		);
	}
}

/** Swappable in tests. */
export const aiGuardDeps: { rateLimitStore: CounterStore } = {
	rateLimitStore: redis,
};

/** One unit per AI request, against both the organization and the user. */
export async function enforceAiRateLimits(
	organizationId: string,
	userId: string,
): Promise<void> {
	const windowSeconds = envInt("TEMPLATE_AI_WINDOW_SECONDS", 3600);
	await enforceRateLimits(aiGuardDeps.rateLimitStore, "AI generation", [
		{
			key: `ai:org:${organizationId}`,
			max: envInt("TEMPLATE_AI_ORG_MAX", 200),
			windowSeconds,
		},
		{
			key: `ai:user:${userId}`,
			max: envInt("TEMPLATE_AI_USER_MAX", 50),
			windowSeconds,
		},
	]);
}
