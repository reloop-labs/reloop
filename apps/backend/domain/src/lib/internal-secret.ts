import { timingSafeEqual } from "node:crypto";
import { sanitizeInternalSecret } from "@reloop/auth/middleware";
import { domainConfig } from "@reloop/domain/domain.config";
import { AuthErrors } from "@reloop/domain/error/domain.error-response";

/** Header our own infrastructure (KumoMTA, Dovecot, services) sends. */
export const INTERNAL_SECRET_HEADER = "x-internal-secret";

// Known insecure defaults are dropped in production, so a misconfigured
// deploy rejects every internal call instead of trusting a public value.
const configuredSecret = sanitizeInternalSecret(
	domainConfig.RELOOP_INTERNAL_SECRET,
	domainConfig.NODE_ENV,
);

/**
 * Whether `header` is the internal secret. Constant-time, so the comparison
 * does not leak how much of a guess was right.
 */
export function isInternalSecret(
	header: string | null | undefined,
	secret: string | undefined = configuredSecret,
): boolean {
	if (!secret || !header) return false;
	const a = Buffer.from(header);
	const b = Buffer.from(secret);
	return a.length === b.length && timingSafeEqual(a, b);
}

/**
 * Throws 401 unless the caller holds the internal secret. Routes that hand
 * out secrets (DKIM private keys, relay passwords) or answer questions only
 * the MTA should ask use this: an org API key, OAuth token or session is
 * never enough on its own.
 */
export function assertInternalSecret(
	header: string | null | undefined,
	secret: string | undefined = configuredSecret,
): void {
	if (!isInternalSecret(header, secret)) {
		throw AuthErrors.unauthorized(
			"Internal secret required",
			"This endpoint is only for Reloop's own mail servers.",
		);
	}
}
