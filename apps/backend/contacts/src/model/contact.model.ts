import { cursorPageFields, cursorQuery } from "@reloop/auth/middleware";
import { t } from "elysia";

export namespace ContactModel {
	/** Input bounds: unbounded bodies let one request bloat the org's data. */
	const MAX_PROPERTIES_PER_CONTACT = 100;
	const MAX_PROPERTY_VALUE_LENGTH = 4096;
	const MAX_IDS_PER_REQUEST = 100;

	// Email validation pattern
	const emailPattern = /^[^\s@]+@[^\s@]+\.[^\s@]+$/;

	// Contact status values
	export const statusValues = [
		"subscribed",
		"unsubscribed",
		"blocked",
	] as const;

	// Contact Models
	export const createContactBody = t.Object(
		{
			email: t.String({
				pattern: emailPattern.source,
				maxLength: 255,
				description: "Contact email address",
			}),
			firstName: t.Optional(
				t.String({ maxLength: 255, description: "Contact first name" }),
			),
			lastName: t.Optional(
				t.String({ maxLength: 255, description: "Contact last name" }),
			),
			status: t.Optional(
				t.Union(
					[
						t.Literal("subscribed"),
						t.Literal("unsubscribed"),
						t.Literal("blocked"),
					],
					{
						description: "Contact subscription status",
						default: "subscribed",
					},
				),
			),
			properties: t.Optional(
				t.Record(
					t.String({ pattern: "^[a-z0-9_]+$" }),
					t.Union([
						t.String({ maxLength: MAX_PROPERTY_VALUE_LENGTH }),
						t.Number(),
					]),
					{
						// Unknown keys create org-wide property definitions, so the
						// number per request is capped.
						maxProperties: MAX_PROPERTIES_PER_CONTACT,
						description: "Contact properties as key-value pairs",
					},
				),
			),
			groupIds: t.Optional(
				t.Array(t.String(), {
					maxItems: MAX_IDS_PER_REQUEST,
					description: "Array of group IDs to add the contact to",
				}),
			),
			channels: t.Optional(
				t.Array(
					t.Object({
						channelId: t.String({ description: "Channel identifier" }),
						subscription: t.Union([t.Literal("opt_in"), t.Literal("opt_out")], {
							description: "Subscription status for the channel",
						}),
					}),
					{
						maxItems: MAX_IDS_PER_REQUEST,
						description: "Array of channels to enroll the contact in",
					},
				),
			),
		},
		{
			examples: [
				{
					email: "john.doe@example.com",
					firstName: "John",
					lastName: "Doe",
					status: "subscribed",
					properties: {
						company: "Reloop",
						role: "Developer",
					},
				},
			],
		},
	);

	export type CreateContactBody = typeof createContactBody.static;

	// Bulk create contacts (multiple emails)
	export const createContactsBody = t.Object({
		emails: t.Array(
			t.String({
				pattern: emailPattern.source,
				description: "Contact email address",
			}),
			{
				minItems: 1,
				description: "Array of email addresses to add as contacts",
			},
		),
	});

	export type CreateContactsBody = typeof createContactsBody.static;

	export const updateContactBody = t.Object(
		{
			email: t.Optional(
				t.String({
					pattern: emailPattern.source,
					maxLength: 255,
					description: "Contact email address",
				}),
			),
			firstName: t.Optional(
				t.String({ maxLength: 255, description: "Contact first name" }),
			),
			lastName: t.Optional(
				t.String({ maxLength: 255, description: "Contact last name" }),
			),
			status: t.Optional(
				t.Union(
					[
						t.Literal("subscribed"),
						t.Literal("unsubscribed"),
						t.Literal("blocked"),
					],
					{
						description: "Contact subscription status",
					},
				),
			),
			properties: t.Optional(
				t.Record(
					t.String({ pattern: "^[a-z_]+$" }),
					t.Union([
						t.String({ maxLength: MAX_PROPERTY_VALUE_LENGTH }),
						t.Number(),
					]),
					{
						// Unknown keys create org-wide property definitions, so the
						// number per request is capped.
						maxProperties: MAX_PROPERTIES_PER_CONTACT,
						description: "Contact properties as key-value pairs to update",
					},
				),
			),
		},
		{
			examples: [
				{
					email: "john.doe@example.com",
					firstName: "John",
					lastName: "Doe",
					status: "subscribed",
					properties: {
						company: "Reloop",
						role: "Developer",
					},
				},
			],
		},
	);

	export type UpdateContactBody = typeof updateContactBody.static;

	export const contactBaseResponse = t.Object(
		{
			object: t.Literal("contact", { default: "contact" }),
			id: t.String({ description: "Unique contact identifier" }),
			email: t.String({ description: "Contact email address" }),
			firstName: t.Union([t.String(), t.Null()], {
				description: "Contact first name",
			}),
			lastName: t.Union([t.String(), t.Null()], {
				description: "Contact last name",
			}),
			status: t.Union(
				[
					t.Literal("subscribed"),
					t.Literal("unsubscribed"),
					t.Literal("blocked"),
				],
				{
					description: "Contact subscription status",
				},
			),
			properties: t.Record(
				t.String({ pattern: "^[a-z_]+$" }),
				t.Union([t.String(), t.Number()]),
				{
					description: "Contact properties as key-value pairs",
					default: {},
				},
			),
			groups: t.Array(
				t.Object({
					id: t.String({ description: "Group ID" }),
					name: t.String({ description: "Group name" }),
				}),
				{
					description: "Groups this contact belongs to",
					default: [],
				},
			),
			channels: t.Array(
				t.Object({
					id: t.String({ description: "Channel ID" }),
					name: t.String({ description: "Channel name" }),
					subscription: t.Union([t.Literal("opt_in"), t.Literal("opt_out")], {
						description: "Contact's subscription status for this channel",
					}),
				}),
				{
					description: "Channels this contact is enrolled in",
					default: [],
				},
			),
			suppressionReason: t.Union(
				[
					t.Literal("hard_bounce"),
					t.Literal("spam_complaint"),
					t.Literal("mailbox_full"),
					t.Null(),
				],
				{
					description: "Suppression reason, or null if not suppressed",
					default: null,
				},
			),
			suppressedAt: t.Union([t.Date(), t.Null()], {
				description: "When the contact was suppressed, or null",
				default: null,
			}),
			suppressionSource: t.Optional(
				t.Union([t.Literal("system"), t.Literal("manual"), t.Null()], {
					description:
						"Who suppressed the contact: `system` (bounce, full mailbox or spam complaint) or `manual` (added by a person). Null if not suppressed.",
				}),
			),
			suppressionNote: t.Optional(
				t.Union([t.String(), t.Null()], {
					description: "Reason given when the contact was suppressed manually",
				}),
			),
			createdAt: t.Date(),
			updatedAt: t.Date(),
		},
		{
			examples: [
				{
					object: "contact",
					id: "con_123456789",
					email: "john.doe@example.com",
					firstName: "John",
					lastName: "Doe",
					status: "subscribed",
					properties: {
						company: "Reloop",
						role: "Developer",
					},
					groups: [{ id: "grp_123", name: "Beta Testers" }],
					channels: [
						{ id: "tpc_123", name: "Newsletter", subscription: "opt_in" },
					],
					suppressionReason: null,
					suppressedAt: null,
					createdAt: "2026-03-23T10:00:00Z",
					updatedAt: "2026-03-23T10:00:00Z",
				},
			],
		},
	);

	export const contactResponse = t.Composite([
		contactBaseResponse,
		t.Object({
			event: t.String({ description: "Event ID for the mutation" }),
		}),
	]);

	export type ContactResponse = typeof contactResponse.static;

	export const contactListItem = contactBaseResponse;
	export type ContactListItem = typeof contactListItem.static;

	export const contactListResponse = t.Object({
		object: t.Literal("contact", { default: "contact" }),
		contacts: t.Array(contactListItem),
		total: t.Number(),
		page: t.Number(),
		limit: t.Number(),
		...cursorPageFields,
		totalContacts: t.Number({
			description: "Total number of contacts in organization",
		}),
		subscribedContacts: t.Number({
			description: "Total number of subscribed contacts",
		}),
		unsubscribedContacts: t.Number({
			description: "Total number of unsubscribed contacts",
		}),
		event: t.String({ description: "Event ID for the list request" }),
	});

	export type ContactListResponse = typeof contactListResponse.static;

	/** 7-day audience activity (new subscribed / unsubscribed signals per day). */
	export const subscriptionActivityResponse = t.Object({
		object: t.Literal("contact_subscription_activity", {
			default: "contact_subscription_activity",
		}),
		days: t.Number({ description: "Number of days included" }),
		dates: t.Array(t.String({ description: "ISO date YYYY-MM-DD (UTC)" })),
		subscribed: t.Array(
			t.Number({
				description: "New subscribed contacts created that day",
			}),
		),
		unsubscribed: t.Array(
			t.Number({
				description:
					"Contacts currently unsubscribed whose status was last updated that day",
			}),
		),
		event: t.String({ description: "Event ID for the stats request" }),
	});

	export type SubscriptionActivityResponse =
		typeof subscriptionActivityResponse.static;

	// Lean contact item for group contact list (no groups/channels)
	export const groupContactItem = t.Object(
		{
			id: t.String({ description: "Unique contact identifier" }),
			email: t.String({ description: "Contact email address" }),
			firstName: t.Union([t.String(), t.Null()], {
				description: "Contact first name",
			}),
			lastName: t.Union([t.String(), t.Null()], {
				description: "Contact last name",
			}),
			status: t.Union(
				[
					t.Literal("subscribed"),
					t.Literal("unsubscribed"),
					t.Literal("blocked"),
				],
				{ description: "Contact subscription status" },
			),
			properties: t.Record(
				t.String({ pattern: "^[a-z_]+$" }),
				t.Union([t.String(), t.Number()]),
				{ description: "Contact properties as key-value pairs", default: {} },
			),
			createdAt: t.Date(),
			updatedAt: t.Date(),
		},
		{
			examples: [
				{
					id: "con_123456789",
					email: "john.doe@example.com",
					firstName: "John",
					lastName: "Doe",
					status: "subscribed",
					properties: { company: "Reloop", role: "Developer" },
					createdAt: "2026-03-23T10:00:00Z",
					updatedAt: "2026-03-23T10:00:00Z",
				},
			],
		},
	);

	export type GroupContactItem = typeof groupContactItem.static;

	export const groupContactListResponse = t.Object({
		object: t.Literal("contact_group", { default: "contact_group" }),
		group: t.Object({
			id: t.String({ description: "Group ID" }),
			name: t.String({ description: "Group name" }),
			createdAt: t.Date(),
			updatedAt: t.Date(),
			contacts: t.Array(groupContactItem),
		}),
		total: t.Number({
			description:
				"Members matching search and status (every member when neither is set)",
		}),
		subscribedContacts: t.Number({
			description: "Members with subscribed status",
		}),
		unsubscribedContacts: t.Number({
			description: "Members with unsubscribed status",
		}),
		page: t.Number(),
		limit: t.Number(),
		...cursorPageFields,
		event: t.String({ description: "Event ID for the list request" }),
	});

	export type GroupContactListResponse = typeof groupContactListResponse.static;

	export const contactQuery = t.Object({
		...cursorQuery,
		page: t.Optional(t.Number({ minimum: 1, default: 1 })),
		limit: t.Optional(t.Number({ minimum: 1, maximum: 100, default: 100 })),
		search: t.Optional(t.String({ description: "Search by email" })),
		status: t.Optional(
			t.String({
				pattern:
					"^(subscribed|unsubscribed|blocked)(,(subscribed|unsubscribed|blocked))*$",
				description:
					"Filter by status. Pass one status, or several comma-separated (e.g. subscribed,blocked) to match any of them.",
			}),
		),
		channelId: t.Optional(
			t.String({
				description:
					"Filter to contacts enrolled in this channel (status = enrolled)",
			}),
		),
		suppressed: t.Optional(
			t.Boolean({
				description:
					"Only contacts on the suppression list (blocked, or suppressed after a hard bounce, full mailbox or spam complaint). Sorted by most recently suppressed.",
			}),
		),
	});

	export type ContactQuery = typeof contactQuery.static;

	export const contactExportQuery = t.Object({
		search: t.Optional(t.String({ description: "Search by email" })),
		status: t.Optional(
			t.Union(
				[
					t.Literal("subscribed"),
					t.Literal("unsubscribed"),
					t.Literal("blocked"),
				],
				{
					description: "Filter by status",
				},
			),
		),
		channelId: t.Optional(
			t.String({
				description:
					"Filter to contacts enrolled in this channel (status = enrolled)",
			}),
		),
		groupId: t.Optional(
			t.String({ description: "Filter to contacts in this group" }),
		),
	});

	export type ContactExportQuery = typeof contactExportQuery.static;

	export const contactExportEmailBody = t.Object({
		search: t.Optional(t.String({ description: "Search by email" })),
		status: t.Optional(
			t.Union(
				[
					t.Literal("subscribed"),
					t.Literal("unsubscribed"),
					t.Literal("blocked"),
				],
				{
					description: "Filter by status",
				},
			),
		),
		channelId: t.Optional(
			t.String({
				description:
					"Filter to contacts enrolled in this channel (status = enrolled)",
			}),
		),
		groupId: t.Optional(
			t.String({ description: "Filter to contacts in this group" }),
		),
	});

	export type ContactExportEmailBody = typeof contactExportEmailBody.static;

	const exportJobStatus = t.Union(
		[
			t.Literal("queued"),
			t.Literal("processing"),
			t.Literal("ready"),
			t.Literal("failed"),
		],
		{
			description:
				"`queued` and `processing` are in progress; `ready` means the download link was emailed; `failed` means it was not.",
		},
	);

	export const contactExportEmailResponse = t.Object({
		exportId: t.String({ description: "Background export job identifier" }),
		status: exportJobStatus,
		statusUrl: t.String({
			description:
				"Poll this URL (also sent as the `Location` header) for the job's status.",
		}),
		totalRows: t.Number({ description: "Contacts matched for the export" }),
		recipient: t.String({
			description: "Account email the download link will be sent to",
		}),
	});

	export const contactExportJobParams = t.Object({
		export_id: t.String({
			description: "Export job ID returned by Email Contacts Export",
		}),
	});

	export const contactExportJobResponse = t.Object(
		{
			object: t.Literal("contact_export", { default: "contact_export" }),
			id: t.String({ description: "Export job ID" }),
			status: exportJobStatus,
			totalRows: t.Number({
				description: "Contacts matched (or exported, once ready)",
			}),
			recipient: t.String({
				description: "Account email the download link is sent to",
			}),
			createdAt: t.String({ format: "date-time" }),
			completedAt: t.Union([t.String({ format: "date-time" }), t.Null()], {
				description: "When the job finished; null while it runs",
			}),
		},
		{
			examples: [
				{
					object: "contact_export",
					id: "exp_abc123",
					status: "ready",
					totalRows: 1520,
					recipient: "owner@example.com",
					createdAt: "2026-10-25T10:00:00.000Z",
					completedAt: "2026-10-25T10:00:12.000Z",
				},
			],
		},
	);

	export type ContactExportEmailResponse =
		typeof contactExportEmailResponse.static;

	// Delete Response
	export const deleteResponse = t.Object(
		{
			success: t.Boolean({ default: true }),
			object: t.Literal("contact", { default: "contact" }),
			id: t.String({ description: "ID of the deleted contact" }),
			event: t.String({ description: "Event ID for the mutation" }),
		},
		{
			examples: [
				{
					success: true,
					object: "contact",
					id: "cont_123456789",
					event: "contact.delete",
				},
			],
		},
	);

	export type DeleteResponse = typeof deleteResponse.static;

	// Error Responses
	export const contactNotFound = t.Object({
		message: t.Literal("Contact not found"),
		why: t.String(),
		fix: t.String(),
	});
	export type ContactNotFound = typeof contactNotFound.static;

	export const addSuppressionBody = t.Object({
		email: t.String({
			pattern: emailPattern.source,
			maxLength: 255,
			description: "Email address to stop sending to",
			examples: ["john.doe@example.com"],
		}),
		reason: t.String({
			maxLength: 500,
			// Must contain a non-whitespace character
			pattern: "\\S",
			description: "Why this address is being suppressed",
			examples: ["Asked to never be contacted again"],
		}),
	});
	export type AddSuppressionBody = typeof addSuppressionBody.static;

	export const suppressionResponse = t.Object({
		object: t.Literal("suppression"),
		contactId: t.String({ description: "Contact that holds the suppression" }),
		email: t.String(),
		suppressionSource: t.Literal("manual"),
		suppressionNote: t.String(),
		suppressedAt: t.Date(),
	});
	export type SuppressionResponse = typeof suppressionResponse.static;

	export const alreadySuppressed = t.Object({
		message: t.Literal("Already suppressed"),
		why: t.String(),
		fix: t.String(),
	});

	export const contactAlreadyExists = t.Object({
		message: t.Literal("Contact already exists"),
		why: t.String(),
		fix: t.String(),
	});
	export type ContactAlreadyExists = typeof contactAlreadyExists.static;

	export const invalidEmail = t.Object({
		message: t.Union([
			t.Literal("Invalid email format"),
			t.Literal("Invalid email"),
		]),
		why: t.String(),
		fix: t.String(),
	});
	export type InvalidEmail = typeof invalidEmail.static;

	export const unauthorized = t.Object({
		message: t.Union([
			t.Literal("Unauthorized access"),
			t.Literal("Unauthorized"),
		]),
		why: t.String(),
		fix: t.String(),
	});
	export type Unauthorized = typeof unauthorized.static;

	export const validationError = t.Object({
		message: t.String(),
		errors: t.Array(
			t.Object({
				field: t.String(),
				message: t.String(),
			}),
		),
	});
	export type ValidationError = typeof validationError.static;

	// Bulk Import Models
	export const bulkImportContactItem = t.Object({
		email: t.String({
			pattern: emailPattern.source,
			description: "Contact email address",
		}),
	});

	export const bulkImportContactsBody = t.Object({
		contacts: t.Array(bulkImportContactItem, {
			minItems: 1,
			maxItems: 1000,
			description: "Array of contacts to import",
		}),
	});

	export type BulkImportContactsBody = typeof bulkImportContactsBody.static;

	export const bulkImportResponse = t.Object({
		created: t.Number({ description: "Number of contacts created" }),
		skipped: t.Number({
			description: "Number of contacts skipped (already exist)",
		}),
		errors: t.Array(
			t.Object({
				email: t.String(),
				reason: t.String(),
			}),
		),
	});

	export type BulkImportResponse = typeof bulkImportResponse.static;

	// Channel params
	export const channelParams = t.Object({
		channel_id: t.String({ description: "Channel ID" }),
	});

	// Group params
	export const groupParams = t.Object({
		group_id: t.String({ description: "Group ID" }),
	});

	// Add Contact to Channel (combined operation)
	export const addContactToChannelBody = t.Object({
		contact_id: t.Optional(t.String({ description: "Contact ID" })),
		email: t.Optional(
			t.String({
				pattern: emailPattern.source,
				description: "Contact email address",
			}),
		),
		subscription: t.Optional(
			t.Union([t.Literal("opt_in"), t.Literal("opt_out")], {
				description: "Subscription status for the channel",
				default: "opt_in",
			}),
		),
	});

	export type AddContactToChannelBody = typeof addContactToChannelBody.static;

	export const addContactToChannelResponse = t.Object({
		contact: contactResponse,
		subscriptionId: t.String({ description: "Created subscription ID" }),
		event: t.String({ description: "Event ID for the mutation" }),
	});

	export type AddContactToChannelResponse =
		typeof addContactToChannelResponse.static;

	// Group Management
	export const addContactToGroupBody = t.Object({
		contact_id: t.Optional(t.String({ description: "Contact ID" })),
		email: t.Optional(
			t.String({
				pattern: emailPattern.source,
				description: "Contact email address",
			}),
		),
	});

	export type AddContactToGroupBody = typeof addContactToGroupBody.static;

	export const addContactToGroupResponse = t.Object(
		{
			success: t.Boolean({ default: true }),
			object: t.Literal("contact", { default: "contact" }),
			id: t.String({ description: "ID of the contact added to the group" }),
			groupId: t.Optional(t.String()),
			groupName: t.Optional(t.Union([t.String(), t.Null()])),
			event: t.String({ description: "Event ID for the mutation" }),
		},
		{
			examples: [
				{
					success: true,
					object: "contact",
					id: "con_123456789",
					event: "contact.update",
				},
			],
		},
	);

	export type AddContactToGroupResponse =
		typeof addContactToGroupResponse.static;

	export const removeContactFromGroupBody = t.Object({
		contact_id: t.Optional(t.String({ description: "Contact ID" })),
		email: t.Optional(
			t.String({
				pattern: emailPattern.source,
				description: "Contact email address",
			}),
		),
	});

	export type RemoveContactFromGroupBody =
		typeof removeContactFromGroupBody.static;

	export const removeContactFromGroupResponse = t.Object(
		{
			success: t.Boolean({ default: true }),
			object: t.Literal("contact", { default: "contact" }),
			id: t.String({ description: "ID of the contact removed from the group" }),
			groupId: t.Optional(t.String()),
			groupName: t.Optional(t.Union([t.String(), t.Null()])),
			event: t.String({ description: "Event ID for the mutation" }),
		},
		{
			examples: [
				{
					success: true,
					object: "contact",
					id: "con_123456789",
					event: "contact.update",
				},
			],
		},
	);

	export type RemoveContactFromGroupResponse =
		typeof removeContactFromGroupResponse.static;

	// Update Channel Status
	export const updateContactChannelBody = t.Object({
		contact_id: t.Optional(t.String({ description: "Contact ID" })),
		email: t.Optional(
			t.String({
				pattern: emailPattern.source,
				description: "Contact email address",
			}),
		),
		subscription: t.Union([t.Literal("opt_in"), t.Literal("opt_out")], {
			description: "Status to update to",
		}),
	});

	export type UpdateContactChannelBody = typeof updateContactChannelBody.static;

	export const updateContactChannelResponse = t.Object(
		{
			success: t.Boolean({ default: true }),
			id: t.Optional(
				t.String({ description: "Contact ID (for audit / history)" }),
			),
			status: t.Union([t.Literal("enrolled"), t.Literal("unenrolled")], {
				description: "Updated channel enrollment status",
			}),
			channelId: t.Optional(t.String()),
			channelName: t.Optional(t.Union([t.String(), t.Null()])),
			subscription: t.Optional(
				t.Union([t.Literal("opt_in"), t.Literal("opt_out")]),
			),
			event: t.String({ description: "Event ID for the mutation" }),
		},
		{
			examples: [
				{
					success: true,
					id: "con_123456789",
					status: "enrolled",
					event: "contact.update",
				},
			],
		},
	);

	export type UpdateContactChannelResponse =
		typeof updateContactChannelResponse.static;
}
