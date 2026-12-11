import { createError } from "evlog";

export class InboxError extends Error {
	constructor(
		public status: number,
		public message: string,
		public code?: string,
	) {
		super(message);
		this.name = "InboxError";
	}
}

export const AuthErrors = {
	unauthorized: (why: string, fix?: string) =>
		createError({
			status: 401,
			message: "Unauthorized",
			why,
			fix: fix ?? "Please provide valid credentials",
		}),
	authenticationFailed: (why: string, fix?: string) =>
		createError({
			status: 401,
			message: "Authentication failed",
			why,
			fix: fix ?? "Check your credentials and try again",
		}),
};

export const InboxErrors = {
	mailboxNotFound: (address: string) =>
		createError({
			status: 404,
			message: "Mailbox not found",
			why: `The mailbox ${address} was not found or is not authorized for your organization`,
			fix: "Ensure the mailbox exists and belongs to your organization",
		}),
	messageNotFound: (messageId: string) =>
		createError({
			status: 404,
			message: "Message not found",
			why: `The message with ID ${messageId} was not found`,
			fix: "Verify the message ID and ensure it belongs to your organization",
		}),
	threadNotFound: (threadId: string) =>
		createError({
			status: 404,
			message: "Thread not found",
			why: `The thread with ID ${threadId} was not found`,
			fix: "Verify the thread ID and ensure it belongs to your organization",
		}),
	mailstoreUnavailable: (why: string) =>
		createError({
			status: 503,
			message: "Mail store unavailable",
			why,
			fix: "Retry in a few seconds; mailbox contents are not affected",
		}),
	databaseError: (message: string) =>
		createError({
			status: 500,
			message: "Database operation failed",
			why: message,
			fix: "Please try again later or contact support if the issue persists",
		}),
	inboxLimitReached: ({ used, limit }: { used: number; limit: number }) =>
		createError({
			status: 402,
			message: "Inbox limit reached",
			why: `Your plan allows ${limit} agent inbox${limit === 1 ? "" : "es"} and you already have ${used}.`,
			fix: "Delete an existing inbox or upgrade your plan to add more.",
		}),
	apiKeyMailboxNotAllowed: (target: string) =>
		createError({
			status: 403,
			message: "API key is not allowed to access this mailbox",
			why: `This API key is restricted to specific domains or addresses, and ${target} is not one of them`,
			fix: "Use a mailbox the key allows, or use a key with access to this domain or address",
			link: "https://reloop.sh/docs/learn/api-keys",
		}),
};
