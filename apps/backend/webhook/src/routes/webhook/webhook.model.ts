import { cursorPageFields, cursorQuery } from "@reloop/auth/middleware";
import {
	ACTIVE_WEBHOOK_EVENTS,
	WEBHOOK_EVENTS,
	type WebhookEventName,
} from "@reloop/webhook-events";
import { t } from "elysia";

export namespace WebhookModel {
	// Allow http for local/dev endpoints; delivery still prefers https in prod.
	const urlPattern = /^https?:\/\/.+/;
	const maskedSecretExample = "***masked***";

	/** Events allowed on create / trigger (subscribable). */
	const activeEventIds = ACTIVE_WEBHOOK_EVENTS.map((event) => event.id);
	const activeEventRegex = new RegExp(
		`^(${activeEventIds.join("|").replace(/\./g, "\\.")})$`,
	);

	/**
	 * Full catalog + loose string for response validation.
	 * Existing webhooks may still hold inactive/legacy event IDs
	 * (e.g. domain.list, contact.create) — list/get must not 500 on those.
	 */
	const knownEventIds = WEBHOOK_EVENTS.map((event) => event.id);
	const knownEventRegex = new RegExp(
		`^(${knownEventIds.join("|").replace(/\./g, "\\.")})$`,
	);

	export const webhookIdParam = t.String({
		minLength: 1,
		description: "Webhook ID",
	});

	export const createWebhookBody = t.Object(
		{
			description: t.String({
				minLength: 1,
				maxLength: 255,
				description: "Webhook description",
				error: "Please provide a valid webhook description",
			}),
			url: t.String({
				pattern: urlPattern.source,
				description: "Webhook URL",
				error: "Please provide a valid webhook URL",
			}),
			events: t.Array(
				t.String({
					pattern: activeEventRegex.source,
					error: "Invalid or inactive event ID provided",
				}),
				{
					minItems: 1,
					description: "Array of active event IDs to subscribe to",
					error: "Please provide at least one valid event ID to subscribe to",
				},
			),
		},
		{
			examples: [
				{
					description: "My Webhook",
					url: "https://example.com/webhooks/reloop",
					events: ["email.sent", "email.delivered", "domain.create"],
				},
			],
		},
	);

	export type CreateWebhookBody = Omit<
		typeof createWebhookBody.static,
		"events"
	> & {
		events: WebhookEventName[];
	};

	export const updateWebhookBody = t.Object(
		{
			description: t.Optional(
				t.String({
					minLength: 1,
					maxLength: 255,
					description: "Webhook description",
				}),
			),
			name: t.Optional(
				t.String({
					minLength: 1,
					maxLength: 255,
					description: "Webhook name",
				}),
			),
			url: t.Optional(
				t.String({
					pattern: urlPattern.source,
					description: "Webhook URL",
				}),
			),
			events: t.Optional(
				t.Array(
					t.String({
						pattern: activeEventRegex.source,
						error: "Invalid or inactive event ID provided",
					}),
					{
						minItems: 1,
						description: "Array of active event IDs to subscribe to",
						error: "Please provide at least one valid event ID to subscribe to",
					},
				),
			),
			secret: t.Optional(
				t.String({
					minLength: 8,
					maxLength: 255,
					description: "Webhook secret for HMAC signature verification",
				}),
			),
			status: t.Optional(
				t.Union(
					[t.Literal("active"), t.Literal("paused"), t.Literal("disabled")],
					{
						description: "Webhook status",
					},
				),
			),
			customHeaders: t.Optional(
				t.Record(t.String(), t.String(), {
					description: "Custom headers to include in webhook requests",
				}),
			),
			rateLimitEnabled: t.Optional(
				t.Boolean({
					description: "Enable rate limiting",
				}),
			),
			maxRequestsPerMinute: t.Optional(
				t.Number({
					minimum: 1,
					maximum: 1000,
					description: "Maximum requests per minute",
				}),
			),
			maxRetries: t.Optional(
				t.Number({
					minimum: 0,
					maximum: 10,
					description: "Maximum retry attempts",
				}),
			),
			retryBackoffMultiplier: t.Optional(
				t.Number({
					minimum: 1,
					maximum: 10,
					description: "Retry backoff multiplier",
				}),
			),
			filteringOptions: t.Optional(
				t.Record(t.String(), t.Any(), {
					description: "Event filtering options",
				}),
			),
		},
		{
			examples: [
				{
					name: "Payments Webhook",
					status: "paused",
					events: ["email.sent", "email.delivered"],
					maxRetries: 5,
				},
			],
		},
	);

	export type UpdateWebhookBody = typeof updateWebhookBody.static;

	export const webhookResponse = t.Object(
		{
			id: t.String({ description: "Unique webhook identifier" }),
			name: t.String({ description: "Webhook name" }),
			url: t.String({ description: "Webhook URL" }),
			secret: t.String({
				description:
					"Signing secret. Plaintext only in the create response; masked everywhere else (use the reveal endpoint).",
			}),
			status: t.Union(
				[
					t.Literal("active"),
					t.Literal("paused"),
					t.Literal("disabled"),
					t.Literal("failed"),
				],
				{ description: "Webhook status" },
			),
			customHeaders: t.Union([t.Record(t.String(), t.String()), t.Null()], {
				description: "Custom headers",
			}),
			rateLimitEnabled: t.Boolean({ description: "Rate limiting enabled" }),
			maxRequestsPerMinute: t.Number({
				description: "Max requests per minute",
			}),
			maxRetries: t.Number({ description: "Maximum retry attempts" }),
			retryBackoffMultiplier: t.Number({
				description: "Retry backoff multiplier",
			}),
			filteringOptions: t.Union([t.Record(t.String(), t.Any()), t.Null()], {
				description: "Event filtering options",
			}),
			lastTriggeredAt: t.Union([t.String(), t.Null()], {
				description: "Last triggered timestamp",
			}),
			successCount: t.Number({ description: "Successful delivery count" }),
			failureCount: t.Number({ description: "Failed delivery count" }),
			consecutiveFailures: t.Number({
				description: "Consecutive failure count",
			}),
			/** Daily successful deliveries for the last 7 days (oldest → newest). List only. */
			healthSeries: t.Optional(
				t.Array(t.Number(), {
					description:
						"Daily successful delivery counts for the last 7 days (oldest first)",
				}),
			),
			/** Daily failed deliveries for the last 7 days (oldest → newest). List only. */
			healthFailureSeries: t.Optional(
				t.Array(t.Number(), {
					description:
						"Daily failed delivery counts for the last 7 days (oldest first)",
				}),
			),
			/** Successful deliveries in the last 7 days. List only. */
			healthSuccessCount7d: t.Optional(
				t.Number({ description: "Successful deliveries in the last 7 days" }),
			),
			/** Failed deliveries in the last 7 days. List only. */
			healthFailureCount7d: t.Optional(
				t.Number({ description: "Failed deliveries in the last 7 days" }),
			),
			// Do NOT restrict to active-only — existing rows may hold inactive/legacy IDs.
			events: t.Array(t.String({ minLength: 1 }), {
				description:
					"Subscribed event IDs (includes inactive/legacy if already stored)",
			}),
			createdBy: t.Optional(
				t.Object(
					{
						id: t.String(),
						name: t.Union([t.String(), t.Null()]),
						email: t.String(),
						image: t.Union([t.String(), t.Null()]),
					},
					{ description: "User who created this webhook" },
				),
			),
			createdAt: t.String({ description: "Creation timestamp" }),
			updatedAt: t.String({ description: "Last update timestamp" }),
		},
		{
			examples: [
				{
					id: "wh_123456789",
					name: "Payments Webhook",
					url: "https://example.com/webhooks/reloop",
					secret: maskedSecretExample,
					status: "active",
					customHeaders: {
						"x-source": "reloop",
					},
					rateLimitEnabled: true,
					maxRequestsPerMinute: 60,
					maxRetries: 7,
					retryBackoffMultiplier: 2,
					filteringOptions: null,
					lastTriggeredAt: "2026-03-29T10:00:00Z",
					successCount: 10,
					failureCount: 1,
					consecutiveFailures: 0,
					healthSeries: [2, 1, 4, 3, 5, 2, 6],
					healthFailureSeries: [0, 1, 0, 0, 2, 0, 1],
					healthSuccessCount7d: 23,
					healthFailureCount7d: 4,
					events: ["email.sent", "domain.create"],
					createdAt: "2026-03-29T10:00:00Z",
					updatedAt: "2026-03-29T10:00:00Z",
				},
			],
		},
	);

	export const webhookSecretResponse = t.Object({
		id: t.String({ description: "Webhook identifier" }),
		secret: t.String({ description: "Plaintext signing secret" }),
	});

	export type WebhookResponse = Omit<
		typeof webhookResponse.static,
		"events"
	> & {
		events: WebhookEventName[];
	};

	export const webhookListResponse = t.Object({
		webhooks: t.Array(webhookResponse),
		total: t.Number(),
		page: t.Number(),
		limit: t.Number(),
		...cursorPageFields,
	});

	export type WebhookListResponse = typeof webhookListResponse.static;

	export const webhookQuery = t.Object({
		...cursorQuery,
		page: t.Optional(t.Numeric({ minimum: 1, default: 1 })),
		limit: t.Optional(t.Numeric({ minimum: 1, maximum: 100, default: 10 })),
		status: t.Optional(
			t.Union([
				t.Literal("active"),
				t.Literal("paused"),
				t.Literal("disabled"),
				t.Literal("failed"),
			]),
		),
		organizationId: t.Optional(t.String()),
		userId: t.Optional(t.String()),
	});

	export type WebhookQuery = typeof webhookQuery.static;

	// Shared error response shape — matches EvlogError.toJSON()
	export const evlogError = t.Object({
		name: t.String(),
		message: t.String(),
		status: t.Number(),
		data: t.Optional(
			t.Object({
				why: t.Optional(t.String()),
				fix: t.Optional(t.String()),
				link: t.Optional(t.String()),
			}),
		),
	});
	export type EvlogError = typeof evlogError.static;

	export const deleteWebhookResponse = t.Object(
		{
			id: t.String({ description: "Deleted webhook identifier" }),
			message: t.String({ description: "Success message" }),
		},
		{
			examples: [
				{
					id: "wh_123456789",
					message: "Webhook deleted successfully",
				},
			],
		},
	);
	export type DeleteWebhookResponse = typeof deleteWebhookResponse.static;
	export const triggerWebhookBody = t.Object(
		{
			// Manual trigger: allow any known catalog event so users can test
			// existing inactive/legacy subscriptions too.
			event: t.String({
				pattern: knownEventRegex.source,
				error: "Invalid event ID provided",
			}),
			payload: t.Record(t.String(), t.Any(), {
				description: "Event payload (becomes envelope.data)",
			}),
		},
		{
			examples: [
				{
					event: "domain.create",
					payload: {
						domainId: "dom_123456789",
						domain: "example.com",
					},
				},
			],
		},
	);

	export type TriggerWebhookBody = typeof triggerWebhookBody.static;

	export const triggerWebhookResponse = t.Object({
		success: t.Boolean(),
		message: t.String(),
		jobId: t.Optional(t.String()),
	});

	export type TriggerWebhookResponse = typeof triggerWebhookResponse.static;

	export const signTestEventBody = t.Object({
		webhookId: t.String({
			description: "Webhook ID to sign test payload for",
		}),
		event: t.String({
			pattern: knownEventRegex.source,
			error: "Invalid event ID provided",
		}),
		payload: t.Record(t.String(), t.Any(), {
			description: "Event payload (becomes envelope.data)",
		}),
	});

	export type SignTestEventBody = typeof signTestEventBody.static;

	export const signTestEventResponse = t.Object({
		url: t.String({ description: "Target webhook URL" }),
		headers: t.Record(t.String(), t.String(), {
			description: "Signed headers to include in client fetch",
		}),
		body: t.Record(t.String(), t.Any(), {
			description: "Webhook envelope payload",
		}),
		rawBody: t.String({
			description: "Exact serialized JSON string for HMAC signature",
		}),
	});

	export type SignTestEventResponse = typeof signTestEventResponse.static;

	export const sendTestEventBody = t.Object({
		webhookId: t.String({
			description: "Webhook ID to send the test event for",
		}),
		event: t.String({
			pattern: knownEventRegex.source,
			error: "Invalid event ID provided",
		}),
		payload: t.Record(t.String(), t.Any(), {
			description: "Event payload (becomes envelope.data)",
		}),
		listenerSessionId: t.Optional(
			t.String({
				description:
					"Send to a `reloop webhooks listen` session instead of the webhook URL",
			}),
		),
	});

	export type SendTestEventBody = typeof sendTestEventBody.static;

	export const sendTestEventResponse = t.Object({
		target: t.Union([t.Literal("endpoint"), t.Literal("listener")]),
		url: t.String({ description: "Where the request was delivered" }),
		ok: t.Boolean(),
		responseStatus: t.Union([t.Number(), t.Null()]),
		responseBody: t.Union([t.String(), t.Null()], {
			description:
				"Always null for endpoint sends (the response body is not returned). For listener sends, the truncated body your local endpoint returned.",
		}),
		durationMs: t.Union([t.Number(), t.Null()]),
		error: t.Union([t.String(), t.Null()], {
			description: "Short, generic reason when the send failed",
		}),
		headers: t.Record(t.String(), t.String(), {
			description: "Signed headers that were sent",
		}),
		body: t.Record(t.String(), t.Any(), {
			description: "Webhook envelope that was sent",
		}),
	});

	export type SendTestEventResponse = typeof sendTestEventResponse.static;

	export const listenStreamQuery = t.Object({
		forwardTo: t.Optional(t.String({ maxLength: 2048 })),
	});

	export const listenResultBody = t.Object({
		deliveryId: t.String(),
		status: t.Union([t.Number(), t.Null()]),
		body: t.Union([t.String(), t.Null()]),
		durationMs: t.Number(),
		error: t.Union([t.String(), t.Null()]),
	});

	export const listenSessionResponse = t.Object({
		sessionId: t.String(),
		forwardTo: t.Union([t.String(), t.Null()]),
		client: t.Union([t.String(), t.Null()]),
		connectedAt: t.String(),
	});

	export const listenSessionListResponse = t.Object({
		sessions: t.Array(listenSessionResponse),
	});

	export const webhookDeliveryAttemptResponse = t.Object({
		id: t.String({ description: "Attempt identifier" }),
		attemptNumber: t.Number(),
		status: t.Union([
			t.Literal("pending"),
			t.Literal("success"),
			t.Literal("failed"),
			t.Literal("retrying"),
		]),
		responseStatus: t.Union([t.Number(), t.Null()]),
		responseBody: t.Union([t.String(), t.Null()]),
		responseHeaders: t.Union([t.Record(t.String(), t.String()), t.Null()]),
		durationMs: t.Union([t.Number(), t.Null()]),
		errorMessage: t.Union([t.String(), t.Null()]),
		createdAt: t.String(),
		/** automatic = worker retry; manual = user Resend (replay delivery). */
		source: t.Union([t.Literal("automatic"), t.Literal("manual")]),
		/** True when this is not the first attempt on the original delivery. */
		retriedAutomatically: t.Boolean(),
	});

	export type WebhookDeliveryAttemptResponse =
		typeof webhookDeliveryAttemptResponse.static;

	export const webhookDeliveryResponse = t.Object({
		id: t.String({ description: "Unique delivery identifier" }),
		webhookId: t.String({ description: "Webhook identifier" }),
		webhookEventId: t.Union([t.String(), t.Null()], {
			description: "Event identifier",
		}),
		/** When set, this row is a manual replay of another delivery (hidden from list). */
		replayOfDeliveryId: t.Union([t.String(), t.Null()], {
			description: "Original delivery this row replays, if any",
		}),
		eventType: t.String({ description: "Event type" }),
		eventData: t.Record(t.String(), t.Any(), { description: "Event payload" }),
		status: t.Union(
			[
				t.Literal("pending"),
				t.Literal("success"),
				t.Literal("failed"),
				t.Literal("retrying"),
			],
			{ description: "Delivery status" },
		),
		requestUrl: t.String({ description: "Request URL" }),
		requestHeaders: t.Union([t.Record(t.String(), t.String()), t.Null()]),
		requestBody: t.Union([t.Record(t.String(), t.Any()), t.Null()]),
		responseStatus: t.Union([t.Number(), t.Null()]),
		responseBody: t.Union([t.String(), t.Null()]),
		responseHeaders: t.Union([t.Record(t.String(), t.String()), t.Null()]),
		attemptNumber: t.Number(),
		maxAttempts: t.Number(),
		nextRetryAt: t.Union([t.String(), t.Null()]),
		lastAttemptAt: t.Union([t.String(), t.Null()]),
		errorMessage: t.Union([t.String(), t.Null()]),
		errorDetails: t.Union([t.Record(t.String(), t.Any()), t.Null()]),
		completedAt: t.Union([t.String(), t.Null()]),
		durationMs: t.Union([t.Number(), t.Null()]),
		createdAt: t.String(),
		/**
		 * Combined HTTP attempts for this delivery (worker retries + manual resends),
		 * newest first. Scheduled next retries are represented via nextRetryAt.
		 */
		attempts: t.Array(webhookDeliveryAttemptResponse),
	});

	export type WebhookDeliveryResponse = typeof webhookDeliveryResponse.static;

	export const webhookDeliveryListResponse = t.Object({
		deliveries: t.Array(webhookDeliveryResponse),
		total: t.Number(),
		page: t.Number(),
		limit: t.Number(),
		...cursorPageFields,
	});

	export type WebhookDeliveryListResponse =
		typeof webhookDeliveryListResponse.static;

	export const webhookDeliveryQuery = t.Object({
		...cursorQuery,
		page: t.Optional(t.Numeric({ minimum: 1, default: 1 })),
		limit: t.Optional(t.Numeric({ minimum: 1, maximum: 100, default: 10 })),
		status: t.Optional(
			t.Union([
				t.Literal("pending"),
				t.Literal("success"),
				t.Literal("failed"),
				t.Literal("retrying"),
				t.Literal(""),
			]),
		),
	});

	export type WebhookDeliveryQuery = typeof webhookDeliveryQuery.static;
}
