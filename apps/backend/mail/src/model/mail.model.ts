import { t } from "elysia";

export namespace MailModel {
	// Email validation pattern. The display name may not contain angle
	// brackets, so "a <x@y.com> <z@w.com>" fails here; lists, groups and
	// address-like display names are rejected by assertSingleFromAddress.
	const emailPattern =
		/^(?:[^<>]*<[^\s@<>]+@[^\s@<>]+\.[^\s@<>]+>|[^\s@]+@[^\s@]+\.[^\s@]+)$/;
	// Bounds the upload/URL fetches a single send can trigger.
	export const MAX_ATTACHMENTS = 20;
	const tagPattern = /^[a-zA-Z0-9_-]+$/;
	const variableKeyPattern =
		/^(?!FIRST_NAME$|LAST_NAME$|EMAIL$|UNSUBSCRIBE_URL$)[a-zA-Z0-9_]{1,50}$/;

	export const sendEmailBody = t.Object({
		from: t.String({
			pattern: emailPattern.source,
			description: "Sender email address",
			examples: ["user@example.com", "Your Name <user@example.com>"],
		}),
		to: t.Union([t.String(), t.Array(t.String(), { maxItems: 50 })], {
			description: "Recipient email address(es) (max 50)",
			examples: [
				"recipient@example.com",
				["user1@example.com", "user2@example.com"],
			],
		}),
		subject: t.String({
			minLength: 1,
			maxLength: 255,
			description: "Email subject",
			examples: ["Test Email"],
		}),
		cc: t.Optional(
			t.Union([t.String(), t.Array(t.String(), { maxItems: 50 })], {
				description: "CC email address(es) (max 50)",
				examples: ["cc@example.com"],
			}),
		),
		bcc: t.Optional(
			t.Union([t.String(), t.Array(t.String(), { maxItems: 50 })], {
				description: "BCC email address(es) (max 50)",
				examples: ["bcc@example.com"],
			}),
		),
		text: t.Optional(
			t.String({
				description: "Plain text content",
				examples: ["This is a test email"],
			}),
		),
		html: t.Optional(
			t.String({
				description: "HTML content",
				examples: [
					"<h1>Test Email</h1><p>This is a test email</p>",
					"If not provided, the HTML will be used to generate a plain text version. You can opt out of this behavior by setting value to an empty string.",
				],
			}),
		),
		reply_to: t.Optional(
			t.Union([t.String(), t.Array(t.String())], {
				description:
					"Reply-to email address(es). Must be on the same domain as `from` or a subdomain of it (from `hi@send.example.com` can use `support@example.com`).",
				examples: ["noreply@example.com"],
			}),
		),
		scheduled_at: t.Optional(
			t.String({
				format: "date-time",
				description: "Schedule email to be sent later (ISO 8601)",
				examples: ["2026-08-05T11:52:01.858Z"],
			}),
		),
		headers: t.Optional(
			t.Record(t.String(), t.String(), {
				description: "Custom headers to add to the email",
			}),
		),
		channel_id: t.Optional(
			t.String({
				description: "The channel ID to receive the email",
			}),
		),
		attachments: t.Optional(
			t.Array(
				t.Object({
					content: t.Optional(t.Union([t.String(), t.Unknown()])),
					filename: t.Optional(t.String()),
					path: t.Optional(t.String()),
					content_type: t.Optional(t.String()),
					content_id: t.Optional(t.String()),
				}),
				{
					maxItems: MAX_ATTACHMENTS,
					description: `Email attachments (max ${MAX_ATTACHMENTS}). Their combined size is limited by your plan.`,
				},
			),
		),
		tags: t.Optional(
			t.Array(
				t.Object({
					name: t.String({
						pattern: tagPattern.source,
						maxLength: 256,
						description: "The name of the email tag.",
						error:
							"The name of the email tag. It can only contain ASCII letters (a-z, A-Z), numbers (0-9), underscores (_), or dashes (-). It can contain no more than 256 characters.",
					}),
					value: t.String({
						pattern: tagPattern.source,
						maxLength: 256,
						description: "The value of the email tag.",
						error:
							"The value of the email tag. It can only contain ASCII letters (a-z, A-Z), numbers (0-9), underscores (_), or dashes (-). It can contain no more than 256 characters.",
					}),
				}),
				{ description: "Custom tags passed in key/value pairs" },
			),
		),
		template: t.Optional(
			t.Object(
				{
					id: t.Optional(t.String({ description: "Template ID" })),
					slug: t.Optional(
						t.String({
							maxLength: 128,
							description:
								"Template slug, e.g. welcome-email. Use instead of id.",
						}),
					),
					variables: t.Optional(
						t.Record(
							t.String({
								pattern: variableKeyPattern.source,
								maxLength: 50,
								description: "The key of the variable.",
								error:
									"Variable key may only contain ASCII letters, numbers, and underscores, cannot be more than 50 characters, and cannot be a reserved name (FIRST_NAME, LAST_NAME, EMAIL, UNSUBSCRIBE_URL).",
							}),
							t.Union(
								[
									t.String({
										maxLength: 2000,
										description: "The value of the variable (string).",
									}),
									t.Number({
										maximum: Number.MAX_SAFE_INTEGER,
										description: "The value of the variable (number).",
									}),
								],
								{
									description: "The value of the variable.",
									error:
										"Variable value must be a string (max 2,000 characters) or a number (not greater than 2^53 - 1).",
								},
							),
							{
								description:
									"Variables to replace in the template. Values are HTML-escaped in the HTML body and inserted as-is in the subject and text.",
							},
						),
					),
				},
				{ description: "Email template to use, by id or slug" },
			),
		),
		thread_id: t.Optional(
			t.String({
				description:
					"Thread ID to link this email to an existing conversation thread",
				examples: ["thr_abc123xyz"],
			}),
		),
		idempotency_key: t.Optional(
			t.String({
				maxLength: 500,
				description:
					"Client idempotency key — retries with the same key return the original send without duplicate delivery. Header Idempotency-Key takes precedence.",
				examples: ["order-123-confirmation"],
			}),
		),
	});

	export type SendEmailBody = typeof sendEmailBody.static;

	export const sendEmailResponse = t.Object({
		success: t.Boolean({
			description: "Whether the email was sent successfully",
		}),
		messageId: t.String({
			description: "Unique message ID",
		}),
		status: t.String({
			description: "Email status",
		}),
		timestamp: t.String({
			description: "Timestamp when email was sent",
		}),
		id: t.String({
			description: "Email log database ID",
		}),
	});

	export type SendEmailResponse = typeof sendEmailResponse.static;

	export const sendBatchBody = t.Array(sendEmailBody, {
		minItems: 1,
		maxItems: 100,
		description:
			"Up to 100 emails, each with the same fields as Send email. Recipients are not stored as contacts.",
	});

	export type SendBatchBody = typeof sendBatchBody.static;

	export const batchItemError = t.Object({
		index: t.Number({
			description: "0-based position of the email in the request array",
		}),
		message: t.String({ description: "Why this email was not sent" }),
		why: t.Optional(t.String()),
		fix: t.Optional(t.String()),
		status: t.Optional(
			t.Number({ description: "HTTP status a single send would return" }),
		),
	});

	export type BatchItemError = typeof batchItemError.static;

	export const sendBatchResponse = t.Object({
		data: t.Array(
			t.Object({
				index: t.Number({
					description: "0-based position of the email in the request array",
				}),
				id: t.String({ description: "Email log database ID" }),
				messageId: t.String({ description: "Unique message ID" }),
				status: t.String({ description: "Email status" }),
			}),
			{ description: "Emails that were accepted, in request order" },
		),
		errors: t.Array(batchItemError, {
			description:
				"Emails that were not sent. Empty when every email was accepted.",
		}),
	});

	export type SendBatchResponse = typeof sendBatchResponse.static;

	export const getAttachmentParams = t.Object({
		emailId: t.String({
			description: "The Email ID",
		}),
		id: t.String({
			description: "The Attachment ID",
		}),
	});
	export type GetAttachmentParams = typeof getAttachmentParams.static;

	export const getAttachmentResponse = t.Object({
		object: t.Literal("attachment"),
		id: t.String(),
		filename: t.String(),
		size: t.Number(),
		content_type: t.String(),
		content_disposition: t.String(),
		content_id: t.Optional(t.String()),
		download_url: t.String(),
		expires_at: t.Optional(t.String()),
	});
	export type GetAttachmentResponse = typeof getAttachmentResponse.static;

	export const unauthorized = t.Object({
		message: t.Literal("Authentication required"),
	});
	export type Unauthorized = typeof unauthorized.static;

	export const forbidden = t.Object({
		message: t.Literal("User is not a member of an organization"),
	});
	export type Forbidden = typeof forbidden.static;

	export const badRequest = t.Object({
		message: t.String({
			description: "Error message",
		}),
		why: t.Optional(
			t.String({
				description: "Why the email was not sent",
			}),
		),
		fix: t.Optional(
			t.String({
				description: "How to fix the problem and send again",
			}),
		),
	});
	export type BadRequest = typeof badRequest.static;

	export const internalServerError = t.Object({
		message: t.String({
			description: "Error message",
		}),
	});
	export type InternalServerError = typeof internalServerError.static;

	export const domainNotFound = t.Object({
		message: t.String({
			description: "Domain not found or not authorized",
		}),
	});
	export type DomainNotFound = typeof domainNotFound.static;

	export const mailboxNotFound = t.Object({
		message: t.String({
			description: "Mailbox not found or not authorized",
		}),
	});

	export const tooManyRequests = t.Object({
		message: t.String({
			description: "Rate limit exceeded",
		}),
		why: t.Optional(
			t.String({
				description: "Which rate limit layer was exceeded",
			}),
		),
		fix: t.Optional(
			t.String({
				description: "How to resolve the rate limit",
			}),
		),
	});
	export type TooManyRequests = typeof tooManyRequests.static;

	export const paymentRequired = t.Object({
		message: t.String({
			description: "Email quota exceeded",
		}),
		why: t.Optional(
			t.String({
				description: "Why the send was blocked",
			}),
		),
		fix: t.Optional(
			t.String({
				description: "How to resolve the quota issue",
			}),
		),
	});
	export type PaymentRequired = typeof paymentRequired.static;
}
