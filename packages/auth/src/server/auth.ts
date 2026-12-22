import { createHmac } from "node:crypto";
import { apiKey } from "@better-auth/api-key";
import { cimd } from "@better-auth/cimd";
import { mcp } from "@better-auth/mcp";
import { oauthDeviceAuthorization } from "@better-auth/oauth-provider";
import { BusEvent, bus } from "@reloop/bus";
import { db } from "@reloop/db/client";
import * as schema from "@reloop/db/schema";
import { isSelfHosted } from "@reloop/db/self-hosted";
import { betterAuth } from "better-auth";
import { drizzleAdapter } from "better-auth/adapters/drizzle";
import {
	APIError,
	createAuthMiddleware,
	getSessionFromCtx,
} from "better-auth/api";
import {
	admin,
	bearer,
	emailOTP,
	jwt,
	lastLoginMethod,
	openAPI,
	organization,
} from "better-auth/plugins";
import { and, eq, gt, inArray, isNotNull, or } from "drizzle-orm";
import { log } from "evlog";
import {
	DISPOSABLE_EMAIL_MESSAGE,
	isDisposableEmail,
} from "../disposable-email";
import { handleAuthLifecycleEviction } from "../middleware/eviction/handle-auth-lifecycle-eviction";
import { OAUTH_ORG_CLAIM } from "../middleware/keys";
import {
	canCreateAnotherOrganization,
	createOrganizationQuotaMessage,
	memberRoleIncludesOwner,
} from "../organization-create-quota";
import {
	ORGANIZATION_NAME_MAX_LENGTH,
	organizationNameMaxLengthMessage,
	organizationNameTooLong,
} from "../organization-limits";
import { ac, orgRoles } from "../permissions";
import { platformAc, platformRoles } from "../platform-permissions";
import {
	isEnvFlagEnabled,
	isRegistrationAllowed,
	REGISTRATION_DISABLED_MESSAGE,
} from "../registration-controls";
import { DEFAULT_USER_ROLE, PLATFORM_ADMIN_ROLE } from "../roles";
import {
	createDefaultOtpPolicy,
	defaultOtpIgnoredMessage,
} from "../setup/default-otp";
import { instanceHasUser } from "../setup/setup-status";
import { isUserBanned } from "../user/is-banned";
import {
	USER_NAME_PART_MAX_LENGTH,
	userDisplayNamePartsTooLong,
	userNamePartMaxLengthMessage,
} from "../user-name-limits";
import { fetchClientMetadataResourceBun } from "./cimd-transport";
import { authServerConfig } from "./config";
import { connectedApps } from "./connected-apps";
import { withNativeApplicationTypeDefault } from "./dcr-application-type";
import {
	deviceOrgBinding,
	deviceOrgClaimsExtension,
} from "./device-org-binding";
import { authIpAddressOptions } from "./ip-address";
import { redis } from "./redis";
import { sessionCacheRedis } from "./session-cache-redis";

async function assertCanCreateAnotherOrganization(userId: string) {
	if (isSelfHosted()) return;
	const memberships = await db.query.member.findMany({
		where: eq(schema.member.userId, userId),
		columns: { organizationId: true, role: true },
	});
	const ownedOrgIds = memberships
		.filter((row) => memberRoleIncludesOwner(row.role))
		.map((row) => row.organizationId);
	if (ownedOrgIds.length === 0) return;

	const plans = await db
		.select({
			organizationId: schema.organizationPlan.organizationId,
			planId: schema.organizationPlan.planId,
		})
		.from(schema.organizationPlan)
		.where(inArray(schema.organizationPlan.organizationId, ownedOrgIds));

	const planByOrg = new Map(
		plans.map((row) => [row.organizationId, row.planId]),
	);
	const ownedPlanIds = ownedOrgIds.map(
		(organizationId) => planByOrg.get(organizationId) ?? "free",
	);
	if (!canCreateAnotherOrganization(ownedPlanIds).ok) {
		throw new APIError("FORBIDDEN", {
			message: createOrganizationQuotaMessage(),
		});
	}
}

function assertOrganizationNameLength(name: string | undefined) {
	if (typeof name !== "string") return;
	if (organizationNameTooLong(name)) {
		throw new APIError("BAD_REQUEST", {
			message: organizationNameMaxLengthMessage(ORGANIZATION_NAME_MAX_LENGTH),
		});
	}
}

function assertUserDisplayNameLength(name: string | undefined) {
	if (typeof name !== "string") return;
	if (userDisplayNamePartsTooLong(name)) {
		throw new APIError("BAD_REQUEST", {
			message: userNamePartMaxLengthMessage("Name", USER_NAME_PART_MAX_LENGTH),
		});
	}
}

async function hasPendingInvitation(email: string): Promise<boolean> {
	const [invited] = await db
		.select({ id: schema.invitation.id })
		.from(schema.invitation)
		.where(
			and(
				eq(schema.invitation.email, email),
				eq(schema.invitation.status, "pending"),
				gt(schema.invitation.expiresAt, new Date()),
			),
		)
		.limit(1);

	return Boolean(invited);
}

async function assertRegistrationAllowed(email: string | undefined) {
	const allowed = await isRegistrationAllowed(
		email,
		authServerConfig.DISABLE_SIGNUP,
		hasPendingInvitation,
	);

	if (!allowed) {
		throw new APIError("FORBIDDEN", { message: REGISTRATION_DISABLED_MESSAGE });
	}
}

/** Shown inline on the login page when a suspended user tries to sign in. */
export const SUSPENDED_USER_MESSAGE =
	"Your account has been suspended. Please contact support if you believe this is an error.";

/**
 * Fail-closed banned check before any OTP email is sent. Better Auth's admin
 * plugin only rejects banned users at session creation, so without this a
 * suspended user would still receive a login code by email and only fail at
 * the verify step. Throwing here means no OTP email is sent and the login
 * form can show the error inline instead.
 */
async function assertUserNotSuspended(email: string): Promise<void> {
	const normalized = email.trim().toLowerCase();
	if (!normalized) return;
	try {
		let [found] = await db
			.select({
				banned: schema.user.banned,
				banExpires: schema.user.banExpires,
			})
			.from(schema.user)
			.where(eq(schema.user.email, normalized))
			.limit(1);
		if (!found) {
			const raw = email.trim();
			if (raw && raw !== normalized) {
				[found] = await db
					.select({
						banned: schema.user.banned,
						banExpires: schema.user.banExpires,
					})
					.from(schema.user)
					.where(eq(schema.user.email, raw))
					.limit(1);
			}
		}
		if (found && isUserBanned(found)) {
			throw new APIError("FORBIDDEN", {
				message: SUSPENDED_USER_MESSAGE,
			});
		}
	} catch (error) {
		// Re-throw the suspension error; infra failures fail open so login
		// itself doesn't break when the lookup can't run.
		if (error instanceof APIError) throw error;
		log.error({
			...{ data: error },
			message: "Failed to check suspended status before sending OTP",
		});
	}
}

/** Shown inline on the login page when the address is on the suppression list. */
export const SUPPRESSED_EMAIL_MESSAGE =
	"We can't send a code to this address because earlier emails to it bounced or were reported as spam. Please contact support to have it removed from the suppression list, or use a different email.";

/**
 * Mirrors the mail service's platform-wide suppression check
 * (step-2b-check-suppressions). Without this the OTP send is rejected later in
 * the email worker and the user just never gets a code. Throwing here surfaces
 * the reason inline on the login form instead.
 */
async function assertEmailNotSuppressed(email: string): Promise<void> {
	const normalized = email.trim().toLowerCase();
	if (!normalized) return;
	try {
		const [found] = await db
			.select({ id: schema.contact.id })
			.from(schema.contact)
			.where(
				and(
					eq(schema.contact.email, normalized),
					or(
						eq(schema.contact.status, "blocked"),
						isNotNull(schema.contact.suppressionReason),
					),
				),
			)
			.limit(1);
		if (found) {
			throw new APIError("FORBIDDEN", {
				message: SUPPRESSED_EMAIL_MESSAGE,
			});
		}
	} catch (error) {
		// Infra failures fail open so login itself doesn't break.
		if (error instanceof APIError) throw error;
		log.error({
			...{ data: error },
			message: "Failed to check suppression status before sending OTP",
		});
	}
}

/**
 * Throwaway inboxes make bans free to evade, so they can't sign up or log in.
 * Pure catalogue lookup, no I/O.
 */
function assertEmailNotDisposable(email: string | null | undefined): void {
	if (isDisposableEmail(email)) {
		throw new APIError("FORBIDDEN", { message: DISPOSABLE_EMAIL_MESSAGE });
	}
}

/** Accounts created within this window are treated as signups, not return logins. */
const NEW_USER_SIGNIN_GRACE_MS = 2 * 60 * 1000;

function isRecentlyCreatedUser(user: {
	createdAt?: Date | string | null;
}): boolean {
	if (!user.createdAt) return false;
	const createdAtMs = new Date(user.createdAt).getTime();
	if (Number.isNaN(createdAtMs)) return false;
	return Date.now() - createdAtMs < NEW_USER_SIGNIN_GRACE_MS;
}

async function isOrganizationMember(
	userId: string,
	organizationId: string,
): Promise<boolean> {
	const [row] = await db
		.select({ id: schema.member.id })
		.from(schema.member)
		.where(
			and(
				eq(schema.member.userId, userId),
				eq(schema.member.organizationId, organizationId),
			),
		)
		.limit(1);
	return Boolean(row);
}

async function persistActiveOrganization(
	userId: string | null,
	body: unknown,
): Promise<void> {
	if (!userId || typeof body !== "object" || body === null) return;
	const requested = (body as { organizationId?: unknown }).organizationId;
	if (requested === null) {
		await db
			.update(schema.user)
			.set({ activeOrganizationId: null })
			.where(eq(schema.user.id, userId));
		return;
	}
	if (typeof requested !== "string" || !requested) return;
	if (!(await isOrganizationMember(userId, requested))) return;
	await db
		.update(schema.user)
		.set({ activeOrganizationId: requested })
		.where(eq(schema.user.id, userId));
}

/**
 * `DEFAULT_OTP` only works in development or during initial self-host setup.
 * See `../setup/default-otp`. Never log the code itself.
 */
export const defaultOtpPolicy = createDefaultOtpPolicy({
	defaultOtp: authServerConfig.DEFAULT_OTP,
	nodeEnv: authServerConfig.NODE_ENV,
	setupMode: authServerConfig.SETUP_MODE,
	hasAnyUser: instanceHasUser,
	onIgnored: (reason) => {
		log.warn({ message: defaultOtpIgnoredMessage(reason) });
	},
});

/**
 * Re-reads the `DEFAULT_OTP` decision before any email OTP is issued or
 * checked, and refuses the fixed code once it is no longer honoured (a code
 * issued during setup must not outlive it).
 */
async function guardDefaultOtp(body: unknown): Promise<void> {
	if (!defaultOtpPolicy.configured) return;
	await defaultOtpPolicy.refresh();
	const otp =
		body && typeof body === "object" && "otp" in body
			? (body as { otp?: unknown }).otp
			: undefined;
	if (defaultOtpPolicy.isRejectedOtp(otp)) {
		throw APIError.from("BAD_REQUEST", {
			code: "INVALID_OTP",
			message: "Invalid OTP",
		});
	}
}

export const auth = betterAuth({
	database: drizzleAdapter(db, {
		provider: "pg",
		schema: schema,
	}),
	user: {
		additionalFields: {
			activeOrganizationId: {
				type: "string",
				required: false,
				input: false,
			},
			mode: {
				type: "string",
				required: false,
				input: true,
				defaultValue: "dev",
			},
		},
	},
	/**
	 * Better Auth stores the active org on the *session* (`session.activeOrganizationId`).
	 * We also persist the last-used org on the *user* (`user.activeOrganizationId`) so it
	 * survives across logins. On every new session, copy the user's preference onto the
	 * session so org-scoped endpoints (get-active-member-role, billing, teams, etc.) work
	 * immediately without requiring a manual org switch in the UI.
	 */
	databaseHooks: {
		user: {
			create: {
				before: async (user) => {
					// OAuth signups never hit sendVerificationOTP.
					assertEmailNotDisposable(
						typeof user.email === "string" ? user.email : undefined,
					);
					await assertRegistrationAllowed(
						typeof user.email === "string" ? user.email : undefined,
					);
				},
				// Signup uses the same paths as sign-in (`/sign-in/email-otp`, OAuth
				// callbacks). Emit welcome from the actual user-create hook so first-time
				// accounts get WelcomeEmail regardless of which auth path created them.
				after: async (user) => {
					log.info({
						...{ data: { id: user.id, email: user.email } },
						message: "User registered:",
					});
					try {
						await bus.publish(
							BusEvent.USER_CREATED,
							{
								id: user.id,
								email: user.email,
								name: user.name || undefined,
							},
							{ msgId: `user_created:${user.email}` },
						);
					} catch (error) {
						const message =
							error instanceof Error ? error.message : String(error);
						// Tests (and a down NATS) construct `auth` without bus.connect().
						if (message.includes("Bus not connected")) return;
						log.error({
							...{ data: { message } },
							message: "Failed to publish USER_CREATED",
						});
					}
				},
			},
			update: {
				before: async (user) => {
					assertUserDisplayNameLength(
						typeof user.name === "string" ? user.name : undefined,
					);
				},
			},
		},
		session: {
			create: {
				before: async (session) => {
					const [found] = await db
						.select({
							email: schema.user.email,
							activeOrganizationId: schema.user.activeOrganizationId,
						})
						.from(schema.user)
						.where(eq(schema.user.id, session.userId))
						.limit(1);

					// Existing OAuth users with a throwaway address log in without an
					// OTP, so block them here. Admin impersonation stays allowed so
					// support can still inspect the account.
					if (!session.impersonatedBy) assertEmailNotDisposable(found?.email);

					if (session.activeOrganizationId) return;
					if (!found?.activeOrganizationId) return;
					if (
						!(await isOrganizationMember(
							session.userId,
							found.activeOrganizationId,
						))
					) {
						return;
					}

					return {
						data: {
							...session,
							activeOrganizationId: found.activeOrganizationId,
						},
					};
				},
			},
		},
	},
	secondaryStorage: {
		get: async (key) => {
			return await redis.get(key);
		},
		set: async (key, value, ttl) => {
			if (ttl) await redis.set(key, value, ttl);
			else await redis.set(key, value);
		},
		delete: async (key) => {
			await redis.delete(key);
		},
		// Required by Better Auth 1.7 SecondaryStorage (rate limiting, OTP
		// single-use reads). Backed by the same prefixed RedisCache.
		getAndDelete: async (key) => {
			return await redis.getAndDelete(key);
		},
		increment: async (key, ttl) => {
			return await redis.incrementWithTtl(key, ttl);
		},
	},
	hooks: {
		before: createAuthMiddleware(async (ctx) => {
			if (typeof ctx.path === "string" && ctx.path.includes("email-otp")) {
				await guardDefaultOtp(ctx.body);
			}
			// Better Auth runs sendVerificationOTP as a background task and always
			// answers success, so refusals thrown there never reach the login form.
			// Check here first so the user sees why no code is coming. The same
			// checks stay in sendVerificationOTP as the backstop.
			if (ctx.path === "/email-otp/send-verification-otp") {
				const email = (ctx.body as { email?: unknown } | undefined)?.email;
				if (typeof email === "string") {
					assertEmailNotDisposable(email);
					await assertUserNotSuspended(email);
					await assertEmailNotSuppressed(email);
				}
			}
			if (ctx.path !== "/oauth2/register") return;
			const body = withNativeApplicationTypeDefault(ctx.body);
			if (body) return { context: { body } };
		}),
		after: createAuthMiddleware(async (ctx) => {
			const { path, context } = ctx;
			log.info({ message: String(ctx.path) });

			const cookieHeader =
				typeof ctx.headers?.get === "function"
					? ctx.headers.get("cookie")
					: null;
			let sessionUser = context?.session?.user ?? context?.newSession?.user;

			if (path === "/organization/set-active" && !sessionUser) {
				const current = await getSessionFromCtx(ctx);
				sessionUser = current?.user;
			}

			try {
				await handleAuthLifecycleEviction(sessionCacheRedis, {
					path: String(path),
					cookieHeader,
					userId: sessionUser?.id ?? null,
				});
			} catch (err) {
				log.error({
					...{ data: err },
					message: "Session cache eviction failed",
				});
			}

			if (path === "/organization/set-active") {
				await persistActiveOrganization(sessionUser?.id ?? null, ctx.body);
			}

			if (
				path === "/sign-in/email-otp" ||
				path === "/callback/google" ||
				path === "/callback/github"
			) {
				const data = context.newSession;
				if (data) {
					const { session, user } = data;

					// First-time signup auto-creates a session on these same paths.
					// Skip the security alert so new users only get the welcome email.
					if (isRecentlyCreatedUser(user)) {
						log.info({
							...{ data: user.email },
							message: "Skipping signin alert for newly created user:",
						});
						return;
					}

					log.info({ ...{ data: user.email }, message: "User signed in:" });

					const bucket = Math.floor(Date.now() / 60000);
					await bus.publish(
						BusEvent.SIGNIN_DETECTED,
						{
							email: user.email,
							fullName: user.name || "User",
							browser: session.userAgent || "Unknown Browser",
							os: "Unknown OS",
							ip: session.ipAddress || "0.0.0.0",
							location: "Unknown Location",
						},
						{ msgId: `signin_detected:${user.email}:${bucket}` },
					);
				}
			}
		}),
	},
	baseURL: authServerConfig.BASE_URL,
	basePath: "/api/auth/v1",
	telemetry: { enabled: false },
	emailAndPassword: {
		enabled: true,
		autoSignIn: true,
	},
	// Password sign-up exists only for the self-host setup flow, which calls
	// `auth.api.signUpEmail` in process. Better Auth checks `disabledPaths` in
	// the HTTP router only (`onRequest`, 404), so the server-side call still
	// works while nobody can create an unverified account over HTTP.
	disabledPaths: ["/sign-up/email"],
	socialProviders: {
		...(authServerConfig.GOOGLE_CLIENT_ID &&
		authServerConfig.GOOGLE_CLIENT_SECRET
			? {
					google: {
						clientId: authServerConfig.GOOGLE_CLIENT_ID,
						clientSecret: authServerConfig.GOOGLE_CLIENT_SECRET,
					},
				}
			: {}),
		...(authServerConfig.GITHUB_CLIENT_ID &&
		authServerConfig.GITHUB_CLIENT_SECRET
			? {
					github: {
						clientId: authServerConfig.GITHUB_CLIENT_ID,
						clientSecret: authServerConfig.GITHUB_CLIENT_SECRET,
					},
				}
			: {}),
	},
	secret: authServerConfig.BETTER_AUTH_SECRET,
	session: {
		expiresIn: 60 * 60 * 24 * 7,
		updateAge: 60 * 60 * 24,
		// Required by the MCP OAuth provider when secondaryStorage is set:
		// sessions are persisted to PG (new `session` table) in addition to
		// Redis. Reads still come from secondary storage, so existing
		// Redis-only sessions keep working with no mass logout.
		storeSessionInDatabase: true,
	},
	trustedOrigins: ["*"],
	plugins: [
		jwt(),
		// OAuth 2.1 authorization server + RFC 9728 protected resource for
		// MCP clients. Client identity comes from CIMD documents below, with
		// open dynamic client registration (RFC 7591) as the fallback for
		// clients that only support DCR (Cursor, Windsurf). Registering grants
		// nothing: users still sign in and approve on the consent page. Do
		// NOT also register a separate oauthProvider() — mcp() already is the
		// provider.
		mcp({
			loginPage: authServerConfig.MCP_LOGIN_PAGE,
			consentPage: authServerConfig.MCP_CONSENT_PAGE,
			resource: authServerConfig.MCP_RESOURCE,
			allowDynamicClientRegistration: true,
			allowUnauthenticatedClientRegistration: true,
			// Bind every grant to the organization chosen on the consent page
			// (it is made active before consent is submitted). The org rides on
			// the consent, its tokens, and the access token's org_id claim, and
			// the resolver refuses to use the token in any other org.
			postLogin: {
				page: authServerConfig.MCP_CONSENT_PAGE,
				shouldRedirect: () => false,
				consentReferenceId: ({ session }) => {
					const organizationId = (
						session as { activeOrganizationId?: string | null } | undefined
					)?.activeOrganizationId;
					return organizationId ?? undefined;
				},
			},
			customAccessTokenClaims: ({ referenceId }) =>
				referenceId ? { [OAUTH_ORG_CLAIM]: referenceId } : {},
			extensions: [deviceOrgClaimsExtension(sessionCacheRedis)],
		}),
		// Client ID Metadata Documents, MCP 2026-07-28 profile (pins CIMD
		// draft-00). Bun has no @better-auth/cimd/node equivalent, so the
		// fetch transport is the Bun-native resolve-once + connection-pinning
		// implementation in ./cimd-transport.
		cimd({
			fetchClientMetadataResource: fetchClientMetadataResourceBun,
			metadataProfile: "mcp-2026-07-28",
		}),
		// RFC 8628 device flow issuing OAuth access tokens (the CLI path).
		// Registered OAuth clients poll /oauth2/token with the device_code
		// grant; users approve at DEVICE_VERIFICATION_URI. Every code issued
		// here carries OAuth fields, so /device/token (Better Auth session
		// issuance) rejects them via assertSessionRedemption: device codes
		// cannot be redeemed for a session token, only for OAuth tokens.
		oauthDeviceAuthorization({
			verificationUri: authServerConfig.DEVICE_VERIFICATION_URI,
			validateClient: async (clientId) => {
				// Unknown client IDs are rejected: only registered, enabled
				// OAuth clients may start a device flow. (CIMD-identified
				// clients must be discovered/registered first.)
				const [row] = await db
					.select({
						id: schema.oauthClient.id,
						disabled: schema.oauthClient.disabled,
					})
					.from(schema.oauthClient)
					.where(eq(schema.oauthClient.clientId, clientId))
					.limit(1);
				if (!row) return false;
				return !row.disabled;
			},
			onDeviceAuthRequest: async (clientId, scope) => {
				log.info({
					...{ data: { clientId, scope } },
					message: "Device authorization requested:",
				});
			},
		}),
		connectedApps({ redis: sessionCacheRedis }),
		deviceOrgBinding({ redis: sessionCacheRedis }),
		bearer(),
		admin({
			defaultRole: DEFAULT_USER_ROLE,
			adminRoles: [PLATFORM_ADMIN_ROLE],
			ac: platformAc,
			roles: platformRoles,
		}),
		apiKey({ defaultPrefix: "rl" }),
		lastLoginMethod({
			cookieName: "better-auth.last_used_login_method",
			maxAge: 60 * 60 * 24 * 30,
			customResolveMethod: (ctx) => {
				if (ctx.path.includes("/oauth/callback/google")) {
					return "google";
				}
				if (ctx.path.includes("/oauth/callback/github")) {
					return "github";
				}
				if (ctx.path.includes("/sign-up/email")) {
					return "email";
				}
				if (ctx.path.includes("/sign-in/email")) {
					return "email";
				}
				return null;
			},
		}),
		emailOTP({
			expiresIn: 60 * 15,
			allowedAttempts: 3,
			async sendVerificationOTP({ email, otp, type }) {
				log.info("server", `Sending OTP (${type}) to: ${email}`);
				// Covers both email signup and email login: no code is sent.
				assertEmailNotDisposable(email);
				// Suspended users get an inline login-page error — no email sent.
				await assertUserNotSuspended(email);
				await assertEmailNotSuppressed(email);
				// The fixed code is only issued while honoured (development or
				// initial setup); outside development it is not emailed.
				if (
					defaultOtpPolicy.isDefaultOtp(otp) &&
					authServerConfig.NODE_ENV !== "development"
				)
					return;
				const otpRequestId = createHmac(
					"sha256",
					authServerConfig.BETTER_AUTH_SECRET,
				)
					.update(otp)
					.digest("hex")
					.slice(0, 32);
				try {
					await bus.publish(
						BusEvent.OTP_REQUESTED,
						{ email, otp, type },
						{ msgId: `otp_requested:${email}:${otpRequestId}` },
					);
					log.info("server", `OTP bus event published for ${email} (${type})`);
				} catch (error) {
					log.error({
						...{ data: error },
						message: "Failed to publish OTP event:",
					});

					if (!defaultOtpPolicy.isDefaultOtp(otp)) {
						throw new Error("Failed to send OTP email");
					}
				}
			},
			generateOTP() {
				return defaultOtpPolicy.generateOtp();
			},
		}),
		organization({
			ac,
			roles: orgRoles,
			allowUserToCreateOrganization: !isEnvFlagEnabled(
				authServerConfig.DISABLE_ORG_CREATION,
			),
			additionalFields: {
				organization: {
					billingEmail: {
						type: "string",
						required: false,
						input: true,
					},
					billingName: {
						type: "string",
						required: false,
						input: true,
					},
					externalCustomerId: {
						type: "string",
						required: false,
						input: true,
						unique: true,
					},
					status: {
						type: "string",
						required: false,
						input: true,
						defaultValue: "active",
					},
				},
			},
			async sendInvitationEmail(data) {
				const inviteLink = `${authServerConfig.BASE_URL}/dashboard/signup?inviteId=${data.id}`;
				log.info({
					...{
						email: data.email,
						organization: data.organization.name,
					},
					message: "Organization invitation email requested:",
				});

				if (authServerConfig.NODE_ENV === "development") {
					log.info("server", `Invite URL (DEV): ${inviteLink}`);
				}

				const isResend =
					Date.now() - new Date(data.invitation.createdAt).getTime() > 5000;

				try {
					await bus.publish(
						BusEvent.INVITE_CREATED,
						{
							email: data.email,
							organizationName: data.organization.name,
							inviteLink,
							inviterName:
								data.inviter.user.name ||
								data.inviter.user.email.split("@")[0] ||
								"Someone",
							inviterEmail: data.inviter.user.email,
							isResend,
						},
						{ msgId: `invite_created:${data.id}:${Date.now()}` },
					);
					log.info(
						"server",
						`Organization invite bus event published for ${data.email} (resend: ${isResend})`,
					);
				} catch (error) {
					log.error(
						"server",
						`Failed to publish organization invite event:${error}`,
					);
				}
			},
			// Better Auth's findPendingInvitation ignores expired rows, so a
			// re-invite after expiry would create a second `pending` invite while
			// the old one remains. Cancel expired pending invites for the same
			// email+org before inserting a new one.
			cancelPendingInvitationsOnReInvite: true,
			organizationHooks: {
				beforeCreateOrganization: async ({ organization: org, user }) => {
					assertOrganizationNameLength(org.name);
					await assertCanCreateAnotherOrganization(user.id);
				},
				beforeUpdateOrganization: async ({ organization: org }) => {
					assertOrganizationNameLength(org.name);
				},
				beforeCreateInvitation: async ({ invitation }) => {
					const email = invitation.email.toLowerCase();
					const now = new Date();
					const existing = await db
						.select({
							id: schema.invitation.id,
							expiresAt: schema.invitation.expiresAt,
						})
						.from(schema.invitation)
						.where(
							and(
								eq(schema.invitation.email, email),
								eq(schema.invitation.organizationId, invitation.organizationId),
								eq(schema.invitation.status, "pending"),
							),
						);

					const expiredIds = existing
						.filter((row) => new Date(row.expiresAt).getTime() <= now.getTime())
						.map((row) => row.id);

					if (expiredIds.length === 0) return;

					for (const id of expiredIds) {
						await db
							.update(schema.invitation)
							.set({ status: "canceled" })
							.where(eq(schema.invitation.id, id));
					}

					log.info(
						"server",
						`Canceled ${expiredIds.length} expired pending invitation(s) for ${email} before re-invite`,
					);
				},
				afterAcceptInvitation: async ({ member, user, organization }) => {
					try {
						await bus.publish(
							BusEvent.ORGANIZATION_JOINED,
							{
								organizationId: organization.id,
								orgName: organization.name,
								userId: user.id,
								userEmail: user.email,
								memberName: user.name || user.email,
								inviterName: "Admin",
								role: member.role,
							},
							{ msgId: `org_joined:${organization.id}:${user.id}` },
						);
						log.info(
							"server",
							`Organization joined bus event published for ${user.email}`,
						);

						await db
							.update(schema.user)
							.set({ activeOrganizationId: organization.id })
							.where(eq(schema.user.id, user.id));
						log.info(
							"server",
							`Active organization set to ${organization.id} for user ${user.id}`,
						);
					} catch (error) {
						log.error({
							...{ data: error },
							message:
								"Failed to publish organization joined event or update user:",
						});
					}
				},
			},
		}),
		openAPI({
			path: "/docs",
		}),
	],
	advanced: {
		cookiePrefix: "reloop",
		// Only headers our proxy sets; see ip-address.ts.
		ipAddress: authIpAddressOptions(),
	},
});

interface OpenAPISchemaDocument {
	paths: Record<string, OpenAPIPathItem | undefined>;
	components: Record<string, unknown>;
}

let _schema: OpenAPISchemaDocument | null = null;

const getSchema = async (): Promise<OpenAPISchemaDocument> => {
	if (!_schema) {
		// Better Auth 1.7 serves schema generation as the openAPI plugin's
		// public `/open-api/generate-schema` endpoint. Dispatch internally so
		// this helper never depends on plugin barrel internals.
		const basePath = auth.options.basePath ?? "/api/auth/v1";
		const res = await auth.handler(
			new Request(
				`${authServerConfig.BASE_URL}${basePath}/open-api/generate-schema`,
			),
		);
		if (!res.ok) {
			throw new Error(`openapi generate-schema failed: ${res.status}`);
		}
		_schema = (await res.json()) as OpenAPISchemaDocument;
	}
	return _schema;
};

type OpenAPIPathItem = Record<string, unknown> & {
	[method: string]: { tags?: string[] } | unknown;
};

export const OpenAPI = {
	getPaths: async (prefix = "/api/auth/v1") => {
		try {
			const { paths } = await getSchema();
			const reference: Record<string, OpenAPIPathItem> = {};

			for (const path of Object.keys(paths)) {
				const pathData = paths[path];
				if (!pathData) continue;

				const key = prefix + path;
				const item: OpenAPIPathItem = { ...pathData };
				reference[key] = item;

				for (const method of Object.keys(pathData)) {
					const operation = item[method];
					if (operation && typeof operation === "object") {
						(operation as { tags?: string[] }).tags = ["Better Auth"];
					}
				}
			}

			return reference;
		} catch (error) {
			log.error({
				...{ data: error },
				message: "Failed to generate OpenAPI paths:",
			});
			return {};
		}
	},
	components: async () => {
		try {
			const { components } = await getSchema();
			return components;
		} catch (error) {
			log.error({
				...{ data: error },
				message: "Failed to generate OpenAPI components:",
			});
			return {};
		}
	},
} as const;
