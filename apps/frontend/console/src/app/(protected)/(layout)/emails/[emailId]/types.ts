export type EmailAttachment = {
	id: string;
	filename: string;
	contentType: string;
	size: number;
	storagePath?: string;
	contentDisposition?: string | null;
	contentId?: string | null;
};

export type EmailEvent = {
	id: string;
	type: string;
	metadata?: Record<string, unknown> | null;
	createdAt: string | Date;
};

export type EmailDetailData = {
	id: string;
	messageId: string;
	organizationId: string;
	organizationName?: string | null;
	domainId: string;
	domainName?: string | null;
	userId?: string | null;
	apikeyId?: string | null;
	fromEmail: string;
	fromName?: string | null;
	toEmails: string[] | unknown;
	ccEmails?: string[] | unknown;
	bccEmails?: string[] | unknown;
	replyTo?: string | null;
	subject: string;
	textBody?: string | null;
	htmlBody?: string | null;
	rawMessage?: string | null;
	status: string;
	priority?: string;
	errorMessage?: string | null;
	provider: string;
	providerMessageId?: string | null;
	size: number;
	headers?: Record<string, string> | null;
	sentAt?: string | Date | null;
	deliveredAt?: string | Date | null;
	failedAt?: string | Date | null;
	createdAt: string | Date;
	updatedAt?: string | Date;
	attachments?: EmailAttachment[];
	events?: EmailEvent[];
};

export type ErrorDiagnostic = {
	category: string;
	summary: string;
};

/** Latest deferral while the email is still in flight. */
export type Deferral = {
	at: Date;
	response: string;
	attempts: number;
};

export type Insight = {
	title: string;
	passed: boolean;
	status: string;
	description: string;
};

export type PreviewTheme = "light" | "dark";
