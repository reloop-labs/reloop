import { ErrorResponseSchema } from "@be/template/error/template.error";
import { authMiddleware } from "@be/template/middleware/auth";
import { Elysia, t } from "elysia";
import { createAIStream } from "./ai.controllers";
import {
	AI_LIMITS,
	enforceAiRateLimits,
	resolveAllowedModel,
} from "./ai-guard";

export const aiRoute = new Elysia().use(authMiddleware).post(
	"/ai",
	async ({ body, organizationId, userId }) => {
		const { prompt, model, apiKey, mode = "sse-text" } = body;
		// Validate before metering so a rejected model doesn't burn quota.
		const allowedModel = resolveAllowedModel(model);
		await enforceAiRateLimits(organizationId, userId);

		// The system prompt is always the server's: a caller-chosen one would
		// turn this endpoint into a general-purpose LLM proxy on our keys.
		const stream = await createAIStream({
			prompt,
			model: allowedModel,
			apiKey,
		});

		switch (mode) {
			case "text-stream":
			case "text-response":
				return stream.toTextStreamResponse();

			case "ui-message-stream":
			case "ui-message-response":
				return stream.toUIMessageStreamResponse();

			case "sse-text":
			case "sse-ui":
			default:
				return new Response(
					new ReadableStream({
						async start(controller) {
							const encoder = new TextEncoder();
							for await (const chunk of stream.textStream) {
								controller.enqueue(
									encoder.encode(`data: ${JSON.stringify(chunk)}\n\n`),
								);
							}
							controller.enqueue(encoder.encode("data: [DONE]\n\n"));
							controller.close();
						},
					}),
					{
						headers: {
							"Content-Type": "text/event-stream",
							"Cache-Control": "no-cache",
							Connection: "keep-alive",
						},
					},
				);
		}
	},
	{
		auth: true,
		body: t.Object({
			prompt: t.String({ minLength: 1, maxLength: AI_LIMITS.maxPromptChars }),
			model: t.Optional(t.String({ maxLength: 200 })),
			apiKey: t.Optional(t.String({ maxLength: 500 })),
			mode: t.Optional(
				t.Union([
					t.Literal("text-stream"),
					t.Literal("ui-message-stream"),
					t.Literal("sse-text"),
					t.Literal("sse-ui"),
					t.Literal("text-response"),
					t.Literal("ui-message-response"),
					t.Literal("manual-sse"),
				]),
			),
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
			summary: "Generate AI email template stream",
			description:
				"Streams HTML email templates for the React Email editor. The model must be on the server's allow-list (omit it for the default); the system prompt is fixed by the server. Prompts are capped at 8,000 characters and requests are rate-limited per organization and per user.",
		},
	},
);
