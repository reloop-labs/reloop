import { t } from "elysia";

export namespace AdminModel {
	export const unauthorized = t.Object({
		message: t.Literal("Unauthorized access"),
		why: t.String(),
		fix: t.String(),
	});

	export const paginationQuery = t.Object({
		limit: t.Optional(t.Numeric({ default: 50, minimum: 1, maximum: 200 })),
		offset: t.Optional(t.Numeric({ default: 0, minimum: 0 })),
		q: t.Optional(t.String()),
	});

	export const overviewAttentionItem = t.Object({
		id: t.String(),
		severity: t.Union([
			t.Literal("critical"),
			t.Literal("warning"),
			t.Literal("info"),
		]),
		title: t.String(),
		description: t.String(),
		href: t.String(),
		count: t.Number(),
	});

	export const overviewRecentAuditItem = t.Object({
		id: t.String(),
		actorUserId: t.String(),
		actorEmail: t.Union([t.String(), t.Null()]),
		actorName: t.Union([t.String(), t.Null()]),
		action: t.String(),
		resourceType: t.String(),
		resourceId: t.Union([t.String(), t.Null()]),
		organizationId: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
	});

	export const overviewResponse = t.Object({
		users: t.Number(),
		organizations: t.Object({
			total: t.Number(),
			active: t.Number(),
			suspended: t.Number(),
		}),
		domains: t.Object({
			total: t.Number(),
			active: t.Number(),
			failed: t.Number(),
			suspended: t.Number(),
		}),
		emails: t.Object({
			sentToday: t.Number(),
			bouncedToday: t.Number(),
			failedToday: t.Number(),
		}),
		credits: t.Object({
			totalRemaining: t.Number(),
		}),
		support: t.Object({
			openConversations: t.Number(),
			unreadMessages: t.Number(),
		}),
		attention: t.Array(overviewAttentionItem),
		recentAudit: t.Array(overviewRecentAuditItem),
	});

	const overviewAnalyticsTotals = t.Object({
		emails: t.Number(),
		delivered: t.Number(),
		bounced: t.Number(),
		failed: t.Number(),
		users: t.Number(),
		organizations: t.Number(),
		domains: t.Number(),
	});

	export const overviewAnalyticsResponse = t.Object({
		range: t.Union([t.Literal("7d"), t.Literal("30d"), t.Literal("90d")]),
		from: t.Date(),
		to: t.Date(),
		totals: t.Object({
			current: overviewAnalyticsTotals,
			previous: overviewAnalyticsTotals,
		}),
		daily: t.Array(
			t.Object({
				date: t.String(),
				delivered: t.Number(),
				bounced: t.Number(),
				failed: t.Number(),
				other: t.Number(),
				users: t.Number(),
				organizations: t.Number(),
				domains: t.Number(),
			}),
		),
		domainStatus: t.Object({
			pending: t.Number(),
			verifying: t.Number(),
			active: t.Number(),
			suspended: t.Number(),
			failed: t.Number(),
		}),
		recentDomains: t.Array(
			t.Object({
				id: t.String(),
				domain: t.String(),
				status: t.Union([
					t.Literal("pending"),
					t.Literal("verifying"),
					t.Literal("active"),
					t.Literal("suspended"),
					t.Literal("failed"),
				]),
				organizationId: t.String(),
				organizationName: t.Union([t.String(), t.Null()]),
				createdAt: t.Date(),
			}),
		),
		topOrganizations: t.Array(
			t.Object({
				organizationId: t.String(),
				organizationName: t.Union([t.String(), t.Null()]),
				total: t.Number(),
				delivered: t.Number(),
				bounced: t.Number(),
				failed: t.Number(),
			}),
		),
	});

	export const searchUserItem = t.Object({
		id: t.String(),
		name: t.String(),
		email: t.String(),
		role: t.String(),
		banned: t.Boolean(),
	});

	export const searchOrganizationItem = t.Object({
		id: t.String(),
		name: t.String(),
		slug: t.String(),
		status: t.String(),
	});

	export const searchDomainItem = t.Object({
		id: t.String(),
		domain: t.String(),
		status: t.String(),
		organizationId: t.String(),
		organizationName: t.String(),
	});

	export const searchResponse = t.Object({
		users: t.Array(searchUserItem),
		organizations: t.Array(searchOrganizationItem),
		domains: t.Array(searchDomainItem),
	});

	export const userDetail = t.Object({
		id: t.String(),
		name: t.String(),
		email: t.String(),
		image: t.Union([t.String(), t.Null()]),
		role: t.String(),
		banned: t.Boolean(),
		banReason: t.Union([t.String(), t.Null()]),
		banExpires: t.Union([t.Date(), t.Null()]),
		emailVerified: t.Boolean(),
		activeOrganizationId: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		isSuspect: t.Boolean(),
		suspectReason: t.Union([t.String(), t.Null()]),
		suspectSeverity: t.Union([t.String(), t.Null()]),
		suspectCategory: t.Union([t.String(), t.Null()]),
		suspectUpdatedAt: t.Union([t.Date(), t.Null()]),
		organizations: t.Array(
			t.Object({
				memberId: t.String(),
				role: t.String(),
				joinedAt: t.Date(),
				id: t.String(),
				name: t.String(),
				slug: t.String(),
				status: t.String(),
				billingEmail: t.Union([t.String(), t.Null()]),
				domainCount: t.Number(),
				creditsRemaining: t.Union([t.Number(), t.Null()]),
				creditsUsed: t.Union([t.Number(), t.Null()]),
				monthlyCredits: t.Union([t.Number(), t.Null()]),
				prepaidCredits: t.Union([t.Number(), t.Null()]),
				prepaidExpiresAt: t.Union([t.Date(), t.Null()]),
				planId: t.Union([t.String(), t.Null()]),
			}),
		),
		apiKeys: t.Array(
			t.Object({
				id: t.String(),
				name: t.Union([t.String(), t.Null()]),
				prefix: t.Union([t.String(), t.Null()]),
				start: t.Union([t.String(), t.Null()]),
				enabled: t.Boolean(),
				organizationId: t.String(),
				organizationName: t.String(),
				requestCount: t.Number(),
				lastRequest: t.Union([t.Date(), t.Null()]),
				expiresAt: t.Union([t.Date(), t.Null()]),
				createdAt: t.Date(),
			}),
		),
		supportConversations: t.Array(
			t.Object({
				id: t.String(),
				status: t.Union([t.Literal("open"), t.Literal("closed")]),
				organizationId: t.Union([t.String(), t.Null()]),
				lastMessageAt: t.Date(),
				lastMessagePreview: t.Union([t.String(), t.Null()]),
				createdAt: t.Date(),
			}),
		),
	});

	export const organizationItem = t.Object({
		id: t.String(),
		name: t.String(),
		slug: t.String(),
		status: t.String(),
		createdAt: t.Date(),
		billingEmail: t.Union([t.String(), t.Null()]),
		memberCount: t.Number(),
		domainCount: t.Number(),
		creditsRemaining: t.Union([t.Number(), t.Null()]),
		prepaidCredits: t.Union([t.Number(), t.Null()]),
		planId: t.Union([t.String(), t.Null()]),
		isSuspect: t.Boolean(),
		suspectReason: t.Union([t.String(), t.Null()]),
		suspectSeverity: t.Union([t.String(), t.Null()]),
		suspectCategory: t.Union([t.String(), t.Null()]),
		suspectUpdatedAt: t.Union([t.Date(), t.Null()]),
	});

	export const organizationsResponse = t.Object({
		items: t.Array(organizationItem),
		total: t.Number(),
	});

	export const planInfo = t.Object({
		planId: t.String(),
		monthlyEmails: t.Number(),
		dailyEmailLimit: t.Union([t.Number(), t.Null()]),
		overageEnabled: t.Boolean(),
		maxAgentInboxes: t.Number(),
		maxWebhooks: t.Number(),
		maxCustomDomains: t.Number(),
		maxAttachmentBytes: t.Number(),
		dataRetentionDays: t.Number(),
		dedicatedIpCount: t.Number(),
	});

	export const emailAttachment = t.Object({
		id: t.String(),
		filename: t.String(),
		contentType: t.String(),
		size: t.Number(),
		storagePath: t.Optional(t.String()),
		contentDisposition: t.Optional(t.Union([t.String(), t.Null()])),
		contentId: t.Optional(t.Union([t.String(), t.Null()])),
	});

	export const organizationDetail = t.Object({
		id: t.String(),
		name: t.String(),
		slug: t.String(),
		status: t.String(),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		billingEmail: t.Union([t.String(), t.Null()]),
		billingName: t.Union([t.String(), t.Null()]),
		logo: t.Union([t.String(), t.Null()]),
		externalCustomerId: t.Union([t.String(), t.Null()]),
		isSuspect: t.Boolean(),
		suspectReason: t.Union([t.String(), t.Null()]),
		suspectSeverity: t.Union([t.String(), t.Null()]),
		suspectCategory: t.Union([t.String(), t.Null()]),
		suspectUpdatedAt: t.Union([t.Date(), t.Null()]),
		sendingBlock: t.Union([
			t.Object({
				/** Paused sending domain; null for a legacy org-wide pause. */
				domain: t.Union([t.String(), t.Null()]),
				reason: t.String(),
				bounceRate: t.Number(),
				complaintRate: t.Number(),
				expiresAt: t.Date(),
				createdAt: t.Date(),
			}),
			t.Null(),
		]),
		counts: t.Object({
			members: t.Number(),
			domains: t.Number(),
			apiKeys: t.Number(),
			templates: t.Number(),
			webhooks: t.Number(),
			mailboxes: t.Number(),
			emails: t.Number(),
			supportThreads: t.Number(),
		}),
		emailStats: t.Object({
			today: t.Object({
				sent: t.Number(),
				failed: t.Number(),
				bounced: t.Number(),
				delivered: t.Number(),
			}),
			week: t.Object({
				sent: t.Number(),
				failed: t.Number(),
				bounced: t.Number(),
				delivered: t.Number(),
			}),
		}),
		credits: t.Union([
			t.Object({
				creditsUsed: t.Number(),
				creditsRemaining: t.Number(),
				monthlyCredits: t.Number(),
				status: t.String(),
				currentPeriodStart: t.Date(),
				currentPeriodEnd: t.Date(),
				/** Unexpired pay-as-you-go balance, spent after the monthly pool. */
				prepaidCredits: t.Number(),
				prepaidExpiresAt: t.Union([t.Date(), t.Null()]),
			}),
			t.Null(),
		]),
		plan: t.Union([planInfo, t.Null()]),
		members: t.Array(
			t.Object({
				id: t.String(),
				role: t.String(),
				userId: t.String(),
				userName: t.String(),
				userEmail: t.String(),
				userImage: t.Union([t.String(), t.Null()]),
				userBanned: t.Boolean(),
				userRole: t.String(),
				createdAt: t.Date(),
			}),
		),
		domains: t.Array(
			t.Object({
				id: t.String(),
				domain: t.String(),
				status: t.String(),
				systemVerified: t.Boolean(),
				createdAt: t.Date(),
				registrarCreatedAt: t.Union([t.Date(), t.Null()]),
				ageDays: t.Number(),
				ageCap: t.Optional(t.Union([t.Number(), t.Null()])),
				dailyCap: t.Union([t.Number(), t.Null()]),
				dailyCapOverride: t.Optional(t.Union([t.Number(), t.Null()])),
				sentToday: t.Number(),
				remaining: t.Union([t.Number(), t.Null()]),
				source: t.String(),
				sendingBlockedAt: t.Union([t.Date(), t.Null()]),
				sendingBlockedMessage: t.Union([t.String(), t.Null()]),
				sendingBlockedSource: t.Union([t.String(), t.Null()]),
			}),
		),
		apiKeys: t.Array(
			t.Object({
				id: t.String(),
				name: t.Union([t.String(), t.Null()]),
				prefix: t.Union([t.String(), t.Null()]),
				start: t.Union([t.String(), t.Null()]),
				enabled: t.Boolean(),
				userId: t.String(),
				userEmail: t.String(),
				requestCount: t.Number(),
				lastRequest: t.Union([t.Date(), t.Null()]),
				expiresAt: t.Union([t.Date(), t.Null()]),
				createdAt: t.Date(),
			}),
		),
		templates: t.Array(
			t.Object({
				id: t.String(),
				name: t.String(),
				status: t.String(),
				subject: t.Union([t.String(), t.Null()]),
				fromEmail: t.Union([t.String(), t.Null()]),
				currentVersion: t.Number(),
				updatedAt: t.Date(),
				createdAt: t.Date(),
			}),
		),
		webhooks: t.Array(
			t.Object({
				id: t.String(),
				name: t.String(),
				url: t.String(),
				status: t.String(),
				createdAt: t.Date(),
				updatedAt: t.Date(),
			}),
		),
		mailboxes: t.Array(
			t.Object({
				id: t.String(),
				email: t.String(),
				displayName: t.Union([t.String(), t.Null()]),
				status: t.String(),
				domain: t.Union([t.String(), t.Null()]),
				createdAt: t.Date(),
			}),
		),
		recentEmails: t.Array(
			t.Object({
				id: t.String(),
				fromEmail: t.String(),
				toEmails: t.Any(),
				subject: t.String(),
				status: t.String(),
				createdAt: t.Date(),
				sentAt: t.Union([t.Date(), t.Null()]),
				attachments: t.Array(emailAttachment),
			}),
		),
		supportConversations: t.Array(
			t.Object({
				id: t.String(),
				userId: t.String(),
				status: t.Union([t.Literal("open"), t.Literal("closed")]),
				lastMessageAt: t.Date(),
				lastMessagePreview: t.Union([t.String(), t.Null()]),
				createdAt: t.Date(),
				userName: t.Union([t.String(), t.Null()]),
				userEmail: t.Union([t.String(), t.Null()]),
			}),
		),
		recentAudit: t.Array(
			t.Object({
				id: t.String(),
				actorUserId: t.String(),
				actorEmail: t.Union([t.String(), t.Null()]),
				actorName: t.Union([t.String(), t.Null()]),
				action: t.String(),
				resourceType: t.String(),
				resourceId: t.Union([t.String(), t.Null()]),
				metadata: t.Any(),
				createdAt: t.Date(),
			}),
		),
	});

	export const updateOrgStatusBody = t.Object({
		status: t.Union([
			t.Literal("active"),
			t.Literal("suspended"),
			t.Literal("deleted"),
		]),
		reason: t.Optional(t.String()),
	});

	export const domainItem = t.Object({
		id: t.String(),
		domain: t.String(),
		status: t.String(),
		organizationId: t.String(),
		organizationName: t.String(),
		systemVerified: t.Boolean(),
		sendingBlockedAt: t.Union([t.Date(), t.Null()]),
		sendingBlockedMessage: t.Union([t.String(), t.Null()]),
		sendingBlockedSource: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
	});

	export const domainsResponse = t.Object({
		items: t.Array(domainItem),
		total: t.Number(),
	});

	export const updateDomainStatusBody = t.Object({
		status: t.Union([
			t.Literal("pending"),
			t.Literal("verifying"),
			t.Literal("active"),
			t.Literal("suspended"),
			t.Literal("failed"),
		]),
		reason: t.Optional(t.String()),
	});

	export const blockDomainBody = t.Object({
		message: t.String({ minLength: 1, maxLength: 500 }),
	});

	export const updateDomainCapBody = t.Object({
		dailyCapOverride: t.Union([
			t.Number({ minimum: 1, maximum: 1000000 }),
			t.Null(),
		]),
		reason: t.Optional(t.String()),
	});

	export const creditsBalance = t.Object({
		organizationId: t.String(),
		organizationName: t.String(),
		creditsUsed: t.Number(),
		creditsRemaining: t.Number(),
		monthlyCredits: t.Number(),
		status: t.String(),
		currentPeriodStart: t.Date(),
		currentPeriodEnd: t.Date(),
	});

	export const ledgerItem = t.Object({
		id: t.String(),
		entryType: t.String(),
		delta: t.Number(),
		balanceAfter: t.Number(),
		reason: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
	});

	export const creditsDetailResponse = t.Object({
		balance: t.Union([creditsBalance, t.Null()]),
		ledger: t.Array(ledgerItem),
	});

	export const topupBody = t.Object({
		organizationId: t.String(),
		amount: t.Integer({ minimum: 1, maximum: 100_000_000 }),
		reason: t.Optional(t.String()),
	});

	export const topupResponse = t.Object({
		success: t.Boolean(),
	});

	export const emailItem = t.Object({
		id: t.String(),
		organizationId: t.String(),
		fromEmail: t.String(),
		toEmails: t.Any(),
		subject: t.String(),
		status: t.String(),
		createdAt: t.Date(),
		sentAt: t.Union([t.Date(), t.Null()]),
		attachments: t.Array(emailAttachment),
	});

	export const emailEvent = t.Object({
		id: t.String(),
		type: t.String(),
		metadata: t.Union([t.Any(), t.Null()]),
		createdAt: t.Date(),
	});

	export const emailDetail = t.Object({
		id: t.String(),
		messageId: t.String(),
		organizationId: t.String(),
		organizationName: t.Union([t.String(), t.Null()]),
		domainId: t.String(),
		domainName: t.Union([t.String(), t.Null()]),
		userId: t.Union([t.String(), t.Null()]),
		apikeyId: t.Union([t.String(), t.Null()]),
		fromEmail: t.String(),
		fromName: t.Union([t.String(), t.Null()]),
		toEmails: t.Any(),
		ccEmails: t.Union([t.Any(), t.Null()]),
		bccEmails: t.Union([t.Any(), t.Null()]),
		replyTo: t.Union([t.String(), t.Null()]),
		subject: t.String(),
		textBody: t.Union([t.String(), t.Null()]),
		htmlBody: t.Union([t.String(), t.Null()]),
		rawMessage: t.Optional(t.Union([t.String(), t.Null()])),
		status: t.String(),
		priority: t.String(),
		errorMessage: t.Union([t.String(), t.Null()]),
		provider: t.String(),
		providerMessageId: t.Union([t.String(), t.Null()]),
		size: t.Number(),
		headers: t.Union([t.Record(t.String(), t.String()), t.Null()]),
		sentAt: t.Union([t.Date(), t.Null()]),
		deliveredAt: t.Union([t.Date(), t.Null()]),
		failedAt: t.Union([t.Date(), t.Null()]),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		attachments: t.Array(emailAttachment),
		events: t.Array(emailEvent),
	});

	export const emailsResponse = t.Object({
		items: t.Array(emailItem),
		total: t.Number(),
	});

	export const inboundAttachmentItem = t.Object({
		id: t.String(),
		filename: t.String(),
		contentType: t.String(),
		size: t.Number(),
		contentDisposition: t.Union([t.String(), t.Null()]),
		contentId: t.Union([t.String(), t.Null()]),
	});

	export const inboundEmailItem = t.Object({
		id: t.String(),
		organizationId: t.String(),
		organizationName: t.Union([t.String(), t.Null()]),
		mailboxId: t.String(),
		mailboxEmail: t.Union([t.String(), t.Null()]),
		fromEmail: t.String(),
		fromName: t.Union([t.String(), t.Null()]),
		toEmails: t.Any(),
		subject: t.Union([t.String(), t.Null()]),
		status: t.String(),
		isSpam: t.Boolean(),
		spamScore: t.Union([t.Number(), t.Null()]),
		size: t.Number(),
		createdAt: t.Date(),
		attachments: t.Array(inboundAttachmentItem),
	});

	export const inboundEmailDetail = t.Object({
		id: t.String(),
		mailboxId: t.String(),
		mailboxEmail: t.Union([t.String(), t.Null()]),
		mailboxDisplayName: t.Union([t.String(), t.Null()]),
		organizationId: t.String(),
		organizationName: t.Union([t.String(), t.Null()]),
		fromEmail: t.String(),
		fromName: t.Union([t.String(), t.Null()]),
		toEmails: t.Any(),
		ccEmails: t.Union([t.Any(), t.Null()]),
		bccEmails: t.Union([t.Any(), t.Null()]),
		replyTo: t.Union([t.String(), t.Null()]),
		subject: t.String(),
		textBody: t.Union([t.String(), t.Null()]),
		htmlBody: t.Union([t.String(), t.Null()]),
		snippet: t.Union([t.String(), t.Null()]),
		rawMessage: t.Optional(t.Union([t.String(), t.Null()])),
		size: t.Number(),
		status: t.String(),
		isRead: t.Boolean(),
		isStarred: t.Boolean(),
		isSpam: t.Boolean(),
		spamScore: t.Union([t.Number(), t.Null()]),
		messageId: t.Union([t.String(), t.Null()]),
		threadId: t.Union([t.String(), t.Null()]),
		inReplyTo: t.Union([t.String(), t.Null()]),
		headers: t.Union([t.Record(t.String(), t.String()), t.Null()]),
		date: t.Union([t.Date(), t.Null()]),
		createdAt: t.Date(),
		attachments: t.Array(inboundAttachmentItem),
	});

	export const inboundEmailsResponse = t.Object({
		items: t.Array(inboundEmailItem),
		total: t.Number(),
	});

	export const auditItem = t.Object({
		id: t.String(),
		actorUserId: t.String(),
		actorEmail: t.Union([t.String(), t.Null()]),
		actorName: t.Union([t.String(), t.Null()]),
		action: t.String(),
		resourceType: t.String(),
		resourceId: t.Union([t.String(), t.Null()]),
		organizationId: t.Union([t.String(), t.Null()]),
		metadata: t.Any(),
		createdAt: t.Date(),
	});

	export const auditResponse = t.Object({
		items: t.Array(auditItem),
		total: t.Number(),
	});

	export const successResponse = t.Object({
		success: t.Boolean(),
	});

	export const suppressionItem = t.Object({
		id: t.String(),
		email: t.String(),
		status: t.String(),
		suppressionReason: t.Union([t.String(), t.Null()]),
		suppressedAt: t.Union([t.Date(), t.Null()]),
		updatedAt: t.Date(),
		organizationId: t.String(),
		organizationName: t.String(),
	});

	export const suppressionsResponse = t.Object({
		items: t.Array(suppressionItem),
		total: t.Number(),
	});

	export const removeSuppressionResponse = t.Object({
		success: t.Boolean(),
		cleared: t.Number(),
	});

	export const supportMessage = t.Object({
		id: t.String(),
		conversationId: t.String(),
		senderUserId: t.String(),
		senderRole: t.Union([t.Literal("user"), t.Literal("admin")]),
		body: t.String(),
		createdAt: t.Date(),
		senderName: t.Union([t.String(), t.Null()]),
		senderEmail: t.Union([t.String(), t.Null()]),
		senderImage: t.Union([t.String(), t.Null()]),
	});

	export const supportConversation = t.Object({
		id: t.String(),
		userId: t.String(),
		organizationId: t.Union([t.String(), t.Null()]),
		status: t.Union([t.Literal("open"), t.Literal("closed")]),
		lastMessageAt: t.Date(),
		lastMessagePreview: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		userName: t.Union([t.String(), t.Null()]),
		userEmail: t.Union([t.String(), t.Null()]),
		userImage: t.Union([t.String(), t.Null()]),
		userLastReadAt: t.Union([t.Date(), t.Null()]),
		adminLastReadAt: t.Union([t.Date(), t.Null()]),
		customerLastActiveAt: t.Union([t.Date(), t.Null()]),
		unreadCount: t.Number(),
	});

	export const supportConversationWithMessages = t.Object({
		conversation: supportConversation,
		messages: t.Array(supportMessage),
	});

	export const supportMyConversationResponse = t.Object({
		conversation: t.Union([supportConversation, t.Null()]),
		messages: t.Array(supportMessage),
	});

	export const supportConversationsResponse = t.Object({
		items: t.Array(supportConversation),
		total: t.Number(),
	});

	export const supportMessagesResponse = t.Object({
		items: t.Array(supportMessage),
		total: t.Number(),
	});

	export const supportUnreadCountResponse = t.Object({
		count: t.Number(),
	});

	export const updateSupportStatusBody = t.Object({
		status: t.Union([t.Literal("open"), t.Literal("closed")]),
	});

	export const createSupportMessageBody = t.Object({
		body: t.String({ minLength: 1, maxLength: 4000 }),
	});

	export const sendingIpKind = t.Union([
		t.Literal("shared"),
		t.Literal("dedicated"),
	]);

	export const sendingIpStatus = t.Union([
		t.Literal("active"),
		t.Literal("disabled"),
		t.Literal("retired"),
	]);

	export const ipWarmupStatus = t.Union([
		t.Literal("pending"),
		t.Literal("active"),
		t.Literal("paused"),
		t.Literal("completed"),
		t.Literal("aborted"),
	]);

	export const ipWarmupOverflow = t.Union([
		t.Literal("shared"),
		t.Literal("defer"),
	]);

	export const mailboxProvider = t.Union([
		t.Literal("gmail"),
		t.Literal("microsoft"),
		t.Literal("yahoo"),
		t.Literal("apple"),
		t.Literal("other"),
	]);

	export const warmupProviderView = t.Object({
		provider: mailboxProvider,
		dailyCap: t.Union([t.Number(), t.Null()]),
		sentToday: t.Number(),
	});

	export const warmupView = t.Object({
		id: t.String(),
		status: ipWarmupStatus,
		overflow: ipWarmupOverflow,
		day: t.Number(),
		dailyCap: t.Union([t.Number(), t.Null()]),
		sentToday: t.Number(),
		providers: t.Array(warmupProviderView),
		startedAt: t.Union([t.Date(), t.Null()]),
		completedAt: t.Union([t.Date(), t.Null()]),
		pausedAt: t.Union([t.Date(), t.Null()]),
	});

	export const sendingIpAssignment = t.Object({
		id: t.String(),
		organizationId: t.String(),
		organizationName: t.Union([t.String(), t.Null()]),
		isPrimary: t.Boolean(),
		assignedAt: t.Date(),
		warmup: t.Union([warmupView, t.Null()]),
	});

	export const sendingIpItem = t.Object({
		id: t.String(),
		address: t.String(),
		hostname: t.String(),
		kind: sendingIpKind,
		status: sendingIpStatus,
		notes: t.Union([t.String(), t.Null()]),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		assignment: t.Union([sendingIpAssignment, t.Null()]),
	});

	export const sendingIpsResponse = t.Object({
		items: t.Array(sendingIpItem),
		total: t.Number(),
	});

	export const createSendingIpBody = t.Object({
		address: t.String({ minLength: 1, maxLength: 45 }),
		hostname: t.String({ minLength: 1, maxLength: 255 }),
		kind: sendingIpKind,
		notes: t.Optional(t.Union([t.String(), t.Null()])),
	});

	export const updateSendingIpBody = t.Object({
		hostname: t.Optional(t.String({ minLength: 1, maxLength: 255 })),
		kind: t.Optional(sendingIpKind),
		status: t.Optional(sendingIpStatus),
		notes: t.Optional(t.Union([t.String(), t.Null()])),
	});

	export const assignSendingIpBody = t.Object({
		organizationId: t.String(),
		isPrimary: t.Optional(t.Boolean()),
		overflow: t.Optional(ipWarmupOverflow),
		startWarmup: t.Optional(t.Boolean()),
	});

	export const warmupActionBody = t.Object({
		action: t.Union([
			t.Literal("pause"),
			t.Literal("resume"),
			t.Literal("complete"),
			t.Literal("restart"),
		]),
	});

	export const organizationSendingIpsResponse = t.Object({
		organizationId: t.String(),
		dedicatedIpCount: t.Number(),
		assignedCount: t.Number(),
		items: t.Array(sendingIpItem),
	});

	export const convertPlanBody = t.Object({
		targetPlanId: t.Optional(
			t.Union([
				t.Literal("individual"),
				t.Literal("startup"),
				t.Literal("enterprise"),
			]),
		),
		mode: t.Optional(t.Union([t.Literal("comped"), t.Literal("paid")])),
		reason: t.Optional(t.String()),
	});

	export const convertPlanResponse = t.Object({
		organizationId: t.String(),
		previousPlanId: t.String(),
		planId: t.String(),
		monthlyEmails: t.Number(),
		dailyEmailLimit: t.Union([t.Number(), t.Null()]),
		overageEnabled: t.Boolean(),
		maxAgentInboxes: t.Number(),
		maxWebhooks: t.Number(),
		maxCustomDomains: t.Number(),
		maxAttachmentBytes: t.Number(),
		dataRetentionDays: t.Number(),
		dedicatedIpCount: t.Number(),
		mode: t.String(),
	});

	export const downgradePlanBody = t.Object({
		reason: t.Optional(t.String()),
	});

	export const downgradePlanResponse = t.Object({
		organizationId: t.String(),
		previousPlanId: t.String(),
		planId: t.String(),
	});

	export const suspectSeverity = t.Union([
		t.Literal("low"),
		t.Literal("medium"),
		t.Literal("high"),
		t.Literal("critical"),
	]);

	export const suspectCategory = t.Union([
		t.Literal("spam"),
		t.Literal("phishing"),
		t.Literal("fraud"),
		t.Literal("abuse"),
		t.Literal("other"),
	]);

	export const updateSuspectBody = t.Object({
		isSuspect: t.Boolean(),
		reason: t.Optional(t.Union([t.String(), t.Null()])),
		severity: t.Optional(t.Union([suspectSeverity, t.Null()])),
		category: t.Optional(t.Union([suspectCategory, t.Null()])),
		flagOrganizations: t.Optional(t.Boolean()),
		flagUsers: t.Optional(t.Boolean()),
	});

	export const suspectItem = t.Object({
		type: t.Union([t.Literal("user"), t.Literal("organization")]),
		id: t.String(),
		name: t.String(),
		identifier: t.String(),
		email: t.Optional(t.Union([t.String(), t.Null()])),
		slug: t.Optional(t.Union([t.String(), t.Null()])),
		isSuspect: t.Boolean(),
		suspectReason: t.Union([t.String(), t.Null()]),
		suspectSeverity: t.Union([t.String(), t.Null()]),
		suspectCategory: t.Union([t.String(), t.Null()]),
		suspectUpdatedAt: t.Union([t.Date(), t.Null()]),
		createdAt: t.Date(),
		associatedCount: t.Number(),
		associatedName: t.Optional(t.Union([t.String(), t.Null()])),
		isSuspended: t.Optional(t.Boolean()),
	});

	export const suspectsListResponse = t.Object({
		items: t.Array(suspectItem),
		total: t.Number(),
		stats: t.Object({
			totalSuspects: t.Number(),
			usersCount: t.Number(),
			orgsCount: t.Number(),
			criticalCount: t.Number(),
			highCount: t.Number(),
		}),
	});

	export const adminUserItem = t.Object({
		id: t.String(),
		name: t.String(),
		email: t.String(),
		image: t.Union([t.String(), t.Null()]),
		role: t.String(),
		banned: t.Boolean(),
		banReason: t.Union([t.String(), t.Null()]),
		emailVerified: t.Boolean(),
		createdAt: t.Date(),
		updatedAt: t.Date(),
		isSuspect: t.Boolean(),
		suspectReason: t.Union([t.String(), t.Null()]),
		suspectSeverity: t.Union([t.String(), t.Null()]),
		suspectCategory: t.Union([t.String(), t.Null()]),
		suspectUpdatedAt: t.Union([t.Date(), t.Null()]),
		organizationCount: t.Number(),
		activeOrgName: t.Union([t.String(), t.Null()]),
	});

	export const adminUsersResponse = t.Object({
		items: t.Array(adminUserItem),
		total: t.Number(),
	});

	// ── Spam risk ──────────────────────────────────────────────────────────
	export const riskLevel = t.Union([
		t.Literal("low"),
		t.Literal("medium"),
		t.Literal("high"),
		t.Literal("critical"),
	]);

	export const riskSignal = t.Object({
		id: t.String(),
		points: t.Number(),
		detail: t.String(),
		domain: t.Optional(t.String()),
	});

	export const spamRiskReport = t.Object({
		organizationId: t.String(),
		name: t.String(),
		slug: t.String(),
		status: t.String(),
		isSuspect: t.Boolean(),
		createdAt: t.Date(),
		score: t.Number(),
		level: riskLevel,
		signals: t.Array(riskSignal),
		stats: t.Object({
			sent7d: t.Number(),
			bounced7d: t.Number(),
			complaints7d: t.Number(),
			sent24h: t.Number(),
			bounceRate: t.Number(),
			complaintRate: t.Number(),
			activeSendingBlock: t.Boolean(),
			pastSendingBlocks: t.Number(),
		}),
		domains: t.Array(
			t.Object({
				domain: t.String(),
				status: t.String(),
				registeredAt: t.Union([t.Date(), t.Null()]),
				signals: t.Array(
					t.Object({ id: t.String(), points: t.Number(), detail: t.String() }),
				),
			}),
		),
	});

	export const spamRiskListResponse = t.Object({
		items: t.Array(spamRiskReport),
		total: t.Number(),
		scanned: t.Number(),
	});

	const recipients = t.Union([t.String(), t.Array(t.String())]);

	export const spamCheckBody = t.Object({
		organizationId: t.Optional(t.String()),
		from: t.String(),
		to: recipients,
		cc: t.Optional(recipients),
		bcc: t.Optional(recipients),
		subject: t.String(),
		text: t.Optional(t.String()),
		html: t.Optional(t.String()),
	});

	export const spamCheckResponse = t.Object({
		verdict: t.Union([
			t.Literal("allow"),
			t.Literal("flag"),
			t.Literal("block"),
		]),
		severity: t.Union([
			t.Literal("none"),
			t.Literal("medium"),
			t.Literal("high"),
		]),
		reasons: t.Array(t.String()),
		internal: t.Object({
			severity: t.String(),
			reasons: t.Array(t.String()),
			phishingTokenCount: t.Number(),
		}),
		rspamd: t.Union([
			t.Object({
				score: t.Number(),
				action: t.String(),
				symbols: t.Array(t.Object({ name: t.String(), score: t.Number() })),
			}),
			t.Null(),
		]),
	});

	export const spamBlockBody = t.Object({
		reason: t.String({ minLength: 1, maxLength: 500 }),
		banUsers: t.Optional(t.Boolean()),
	});

	export const spamBlockResponse = t.Object({
		success: t.Boolean(),
		status: t.Literal("suspended"),
		riskScore: t.Number(),
		riskLevel: riskLevel,
		bannedUserCount: t.Number(),
	});

	export const spamUnblockBody = t.Object({
		reason: t.String({ minLength: 1, maxLength: 500 }),
		unbanUsers: t.Optional(t.Boolean()),
	});

	export const spamUnblockResponse = t.Object({
		success: t.Boolean(),
		status: t.Literal("active"),
		releasedSendingBlocks: t.Number(),
		unbannedUserCount: t.Number(),
	});
}
