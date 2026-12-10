import { TemplateErrors } from "@be/template/error/template.error";
import { templateModel } from "@be/template/model/template.model";
import { templateVersionModel } from "@be/template/model/template-version.model";
import { templateConfig } from "@be/template/template.config";
import {
	type CounterStore,
	enforceRateLimits,
	envInt,
} from "@be/template/utils/rate-limit";
import { redis } from "@be/template/utils/redis";
import {
	INTERNAL_ORG_ID_HEADER,
	INTERNAL_SECRET_HEADER,
	INTERNAL_USER_ID_HEADER,
} from "@reloop/auth/middleware";
import {
	type ApiKeyScope,
	loadApiKeyScope,
	scopeAllowsAddress,
} from "@reloop/db/api-key-scope";
import { fillTripleBraceVars } from "@reloop/db/template-vars";
import { log } from "evlog";

/**
 * Tells mail which API key the caller used, so mail applies that key's
 * sender scope and limits even though the hop itself carries the internal
 * secret. Contract shared with the mail service.
 */
export const API_KEY_ID_HEADER = "x-reloop-api-key-id";

/** Swappable in tests; production uses Redis and Postgres. */
export const testSendDeps: {
	rateLimitStore: CounterStore;
	loadApiKeyScope: (apiKeyId: string) => Promise<ApiKeyScope>;
} = {
	rateLimitStore: redis,
	loadApiKeyScope: (apiKeyId) => loadApiKeyScope(apiKeyId),
};

/** `"Acme <team@acme.com>"` → `team@acme.com`; bare addresses pass through. */
export function senderAddress(from: string): string {
	const match = from.match(/<([^<>]+)>\s*$/);
	return (match?.[1] ?? from).trim();
}

export async function sendTestEmail(params: {
	templateId: string;
	organizationId: string;
	userId?: string;
	/** How the caller authenticated; API keys get their sender scope enforced. */
	authType?: "session" | "apikey" | "internal" | "oauth";
	apiKeyId?: string;
	to: string;
	fromEmail?: string;
	subject?: string;
	html?: string;
	variables: Record<string, any>;
}) {
	const {
		templateId,
		organizationId,
		userId,
		authType,
		apiKeyId,
		to,
		fromEmail,
		subject,
		html,
		variables,
	} = params;

	// 1. Verify template exists and belongs to the organization
	const template = await templateModel.findByIdAndOrg(
		templateId,
		organizationId,
	);
	if (!template) {
		throw TemplateErrors.notFound(templateId);
	}

	// 2. Resolve parameters (prioritize explicit body fields, then template baseline, then fallback defaults)
	const resolvedFromEmail = fromEmail || template.fromEmail;
	if (!resolvedFromEmail) {
		throw TemplateErrors.testFailed(
			"Sender email is required to send a test email. Configure it in template details.",
			"Go to the template editor details and set a valid From Email.",
		);
	}

	// A restricted API key may only send from the domains/addresses it is
	// scoped to. The hop to mail uses the internal secret, so check here
	// rather than relying on mail alone (mail re-checks via API_KEY_ID_HEADER).
	if (authType === "apikey" && apiKeyId) {
		const scope = await testSendDeps.loadApiKeyScope(apiKeyId);
		if (!scopeAllowsAddress(scope, senderAddress(resolvedFromEmail))) {
			throw TemplateErrors.senderNotAllowed(resolvedFromEmail);
		}
	}

	// Mail exempts internal-secret calls from its rate limits, so meter test
	// sends per organization here.
	await enforceRateLimits(testSendDeps.rateLimitStore, "test email", [
		{
			key: `test-send:org:${organizationId}`,
			max: envInt("TEMPLATE_TEST_SEND_ORG_MAX", 30),
			windowSeconds: envInt("TEMPLATE_TEST_SEND_WINDOW_SECONDS", 3600),
		},
	]);

	const resolvedSubject = subject || template.subject || "Test Email";

	// 3. Resolve the HTML template code
	let resolvedHtml = html;
	if (!resolvedHtml) {
		// Fetch the latest version (draft or published)
		const latestVersion =
			await templateVersionModel.getLatestVersion(templateId);
		resolvedHtml = latestVersion?.renderedHtml || "";
	}

	if (!resolvedHtml) {
		throw TemplateErrors.testFailed(
			"Template HTML content is empty. Add content to the template before testing.",
			"Add some content using the editor, or save a draft first.",
		);
	}

	// 4. Resolve variables: merge default variables configured on the template with the provided test variables
	const mergedVariables: Record<string, string | number> = {};

	// A. Reserved default variables
	const RESERVED_VARIABLES: Record<string, string> = {
		FIRST_NAME: "John",
		LAST_NAME: "Doe",
		EMAIL: to,
		UNSUBSCRIBE_URL: "https://reloop.sh/unsubscribe",
		// What the editor's Footer and unsubscribe link insert.
		unsubscribe_url: "https://reloop.sh/unsubscribe",
	};
	for (const [key, val] of Object.entries(RESERVED_VARIABLES)) {
		mergedVariables[key] = val;
	}

	// B. Template's defined default values
	const templateVariables = (template.variables as any[]) || [];
	for (const v of templateVariables) {
		if (v && typeof v === "object" && v.name) {
			if (v.defaultValue !== undefined && v.defaultValue !== null) {
				mergedVariables[v.name] = v.defaultValue;
			}
		}
	}

	// C. Custom input variables (override defaults)
	for (const [key, val] of Object.entries(variables)) {
		if (val !== undefined && val !== null && val !== "") {
			mergedVariables[key] = val;
		}
	}

	// 5. Substitute placeholders the same way a real send does: values are
	// HTML-escaped in the HTML body, raw in the subject.
	const finalSubject = fillTripleBraceVars(resolvedSubject, mergedVariables, {
		html: false,
	});
	const finalHtml = fillTripleBraceVars(resolvedHtml, mergedVariables, {
		html: true,
	});

	const effectiveUserId = userId || template.createdByUserId || "";

	// 6. Send the test email via the Mail service to use the organization's credits and verified domain
	log.info({
		message: "Sending template test email via mail service",
		templateId,
		organizationId,
		userId: effectiveUserId,
		to,
		from: resolvedFromEmail,
		subject: finalSubject,
	});

	const mailBaseUrl = (
		process.env.MAIL_INTERNAL_BASE_URL || templateConfig.BASE_URL
	).replace(/\/$/, "");
	const url = `${mailBaseUrl}/api/mail/v1/send`;

	try {
		const res = await fetch(url, {
			method: "POST",
			headers: {
				"content-type": "application/json",
				"user-agent": "reloop-template/1.0",
				[INTERNAL_SECRET_HEADER]: templateConfig.RELOOP_INTERNAL_SECRET,
				[INTERNAL_USER_ID_HEADER]: effectiveUserId,
				[INTERNAL_ORG_ID_HEADER]: organizationId,
				...(authType === "apikey" && apiKeyId
					? { [API_KEY_ID_HEADER]: apiKeyId }
					: {}),
			},
			body: JSON.stringify({
				from: resolvedFromEmail,
				to,
				subject: finalSubject,
				html: finalHtml,
				reply_to: template.replyTo || undefined,
				tags: [
					{ name: "template", value: templateId },
					{ name: "test", value: "true" },
				],
			}),
		});

		const payload = (await res.json().catch(() => ({}))) as {
			id?: string;
			messageId?: string;
			message?: string;
			why?: string;
			fix?: string;
		};

		if (!res.ok) {
			const why =
				payload.why ||
				payload.message ||
				`Mail service returned status ${res.status}`;
			log.error({
				message: "Template test email send failed via mail service",
				status: res.status,
				why,
				to,
			});
			throw TemplateErrors.testFailed(why, payload.fix);
		}
	} catch (error) {
		if (
			error &&
			typeof error === "object" &&
			"status" in error &&
			(error as any).status === 400
		) {
			throw error;
		}
		log.error({
			message: "Failed to send template test email",
			error: error instanceof Error ? error.message : String(error),
		});
		throw TemplateErrors.testFailed(
			error instanceof Error ? error.message : "Failed to send test email.",
			"Check that the sender domain is verified and you have sufficient email credits.",
		);
	}

	return { success: true };
}
