import { contactsConfig } from "@be/contacts/contacts.config";
import {
	ContactErrors,
	isAppError,
} from "@be/contacts/error/contacts.error-response";
import {
	exportFileKey,
	openExportCsvStream,
} from "@be/contacts/lib/export-storage";
import { isRestrictedApiKey } from "@be/contacts/lib/restricted-key";
import {
	decideExportDownloadAccess,
	loginRedirectLocation,
	wantsHtml,
} from "@be/contacts/routes/contact/export-contacts/export-download.access";
import { verifyExportDownloadToken } from "@be/contacts/routes/contact/export-contacts/export-token.utils";
import {
	createSessionCacheRedis,
	resolveSessionOrApiKey,
} from "@reloop/auth/middleware";
import { resolveInternalBaseUrl } from "@reloop/auth/middleware/internal-base-url";
import { db } from "@reloop/db/client";
import { member } from "@reloop/db/schema";
import { and, eq } from "drizzle-orm";
import { createError } from "evlog";

const authDeps = {
	baseUrl: resolveInternalBaseUrl(contactsConfig.BASE_URL),
	redis: createSessionCacheRedis(contactsConfig.REDIS_URL, 5),
	ttl: 5,
};

async function isMember(
	userId: string,
	organizationId: string,
): Promise<boolean> {
	const row = await db.query.member.findFirst({
		where: and(
			eq(member.userId, userId),
			eq(member.organizationId, organizationId),
		),
		columns: { id: true },
	});
	return Boolean(row);
}

/**
 * Download for emailed exports. The signed token names the export and its
 * organization; the caller must also be signed in as a member of that
 * organization. Signed-out browsers go to the dashboard login and come back.
 */
export async function exportDownloadController({
	token,
	request,
}: {
	token: string;
	request: Request;
}): Promise<Response> {
	try {
		const payload = await verifyExportDownloadToken(token);
		if (!payload) {
			throw createError({
				status: 410,
				message: "Download link expired or invalid",
				why: "The signature did not verify, or the 7-day validity window has passed.",
				fix: "Request a fresh export from the contacts page to get a new link.",
			});
		}

		const ctx = await resolveSessionOrApiKey(request.headers, authDeps, {
			requireOrg: false,
		});
		const access = await decideExportDownloadAccess({
			ctx,
			organizationId: payload.organizationId,
			isMember,
			isRestrictedKey: (apiKeyId) =>
				isRestrictedApiKey({ authType: "apikey", apiKeyId }),
		});
		if (access === "login") {
			if (wantsHtml(request.headers.get("accept"))) {
				const url = new URL(request.url);
				return new Response(null, {
					status: 302,
					headers: {
						Location: loginRedirectLocation(`${url.pathname}${url.search}`),
						"Cache-Control": "no-store",
					},
				});
			}
			throw createError({
				status: 401,
				message: "Authentication required",
				why: "Contact exports can only be downloaded by signed-in members of the organization that created them.",
				fix: "Sign in to Reloop as a member of that organization and open the link again.",
			});
		}
		if (access === "forbidden") {
			throw createError({
				status: 403,
				message: "Not allowed to download this export",
				why: "This export belongs to an organization you are not a member of, or the API key is restricted to specific domains.",
				fix: "Sign in with an account in that organization, use an unrestricted API key, or ask one of its members to export the contacts.",
			});
		}

		const key = exportFileKey(payload.organizationId, payload.exportId);
		// Streamed from S3 rather than buffered: an export can be tens of MB.
		let body: ReadableStream<Uint8Array>;
		try {
			body = await openExportCsvStream(key);
		} catch {
			throw createError({
				status: 410,
				message: "Export file no longer available",
				why: "The file has expired and been cleaned up, or was never generated.",
				fix: "Request a fresh export from the contacts page.",
			});
		}

		const date = new Date().toISOString().split("T")[0];
		return new Response(body, {
			headers: {
				"Content-Type": "text/csv; charset=utf-8",
				"Content-Disposition": `attachment; filename="contacts_${date}.csv"`,
				// Per-user authorization: never store in shared caches.
				"Cache-Control": "private, no-store",
			},
		});
	} catch (error) {
		if (isAppError(error)) {
			throw error;
		}
		throw ContactErrors.databaseError(
			error instanceof Error ? error.message : String(error),
		);
	}
}
