import { ErrorResponseSchema } from "@be/template/error/template.error";
import { authMiddleware } from "@be/template/middleware/auth";
import { templateConfig } from "@be/template/template.config";
import { Elysia, t } from "elysia";
import {
	AI_LIMITS,
	assertAgentInputSize,
	enforceAiRateLimits,
	resolveAllowedModel,
} from "../ai-guard";
import { createAgentEventStream } from "./agent.controllers";
import type { AgentRequestBody } from "./types";

const ChatMessageSchema = t.Object({
	role: t.Union([
		t.Literal("user"),
		t.Literal("assistant"),
		t.Literal("system"),
	]),
	content: t.String({ minLength: 1, maxLength: AI_LIMITS.maxPromptChars }),
});

const AttachmentSchema = t.Object({
	url: t.String({ minLength: 1, maxLength: AI_LIMITS.maxAttachmentUrlChars }),
	mime: t.String({ maxLength: 100 }),
	name: t.String({ maxLength: 255 }),
});

const PlanStepSchema = t.Object({
	id: t.String({ maxLength: 100 }),
	title: t.String({ maxLength: 500 }),
	detail: t.Optional(t.String({ maxLength: 2_000 })),
});

const PlanSchema = t.Object({
	id: t.String({ maxLength: 100 }),
	summary: t.String({ maxLength: 2_000 }),
	steps: t.Array(PlanStepSchema, { minItems: 1, maxItems: 20 }),
});

export const agentRoute = new Elysia().use(authMiddleware).post(
	"/ai/agent",
	async ({ body, organizationId, userId }) => {
		assertAgentInputSize(body);
		const model = resolveAllowedModel(body.model);
		await enforceAiRateLimits(organizationId, userId);
		// `system` is accepted for backwards compatibility but never used: the
		// agent's system prompts are fixed server-side.
		const { system: _ignored, ...rest } = body;
		return createAgentEventStream({
			...(rest as AgentRequestBody),
			model,
			mode: body.mode === "plan" ? "plan" : "agent",
		});
	},
	{
		auth: true,
		body: t.Object({
			mode: t.Optional(t.Union([t.Literal("agent"), t.Literal("plan")])),
			messages: t.Array(ChatMessageSchema, {
				minItems: 1,
				maxItems: AI_LIMITS.maxMessages,
			}),
			templateId: t.Optional(t.String({ maxLength: 100 })),
			editorSnapshot: t.Optional(
				t.Object({
					subject: t.Optional(t.Union([t.String(), t.Null()])),
					previewText: t.Optional(t.Union([t.String(), t.Null()])),
					variables: t.Optional(t.Unknown()),
					renderedHtmlSnippet: t.Optional(t.Union([t.String(), t.Null()])),
					contentJson: t.Optional(t.Union([t.String(), t.Null()])),
				}),
			),
			attachments: t.Optional(
				t.Array(AttachmentSchema, {
					maxItems: templateConfig.VISION_MAX_IMAGES,
				}),
			),
			executePlan: t.Optional(PlanSchema),
			model: t.Optional(t.String({ maxLength: 200 })),
			system: t.Optional(t.String({ maxLength: 8_000 })),
		}),
		response: {
			400: ErrorResponseSchema,
			401: ErrorResponseSchema,
			403: ErrorResponseSchema,
			429: ErrorResponseSchema,
			500: ErrorResponseSchema,
		},
		detail: {
			tags: ["Templates", "AI"],
			summary: "Agentic email template generation (SSE)",
			description:
				"Multi-turn agent/plan harness. Streams step events, plan JSON, and HTML deltas for the template editor AI panel. The model must be on the server's allow-list; input size is capped and requests are rate-limited per organization and per user. Reference images must be public HTTPS PNG, JPEG, GIF or WebP files of at most 5 MB.",
		},
	},
);
