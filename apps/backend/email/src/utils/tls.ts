/**
 * Whether system-mail sends may skip TLS certificate verification.
 *
 * Previously any NODE_ENV other than "production" (staging, or simply unset)
 * set NODE_TLS_REJECT_UNAUTHORIZED=0 process-wide, exposing the SMTP relay
 * password and the platform API key to a MITM. Now it takes an explicit
 * opt-in flag AND an explicit development/test NODE_ENV.
 */
export function allowInsecureTls(
	nodeEnv: string | undefined,
	flag: string | undefined,
): boolean {
	const env = (nodeEnv ?? "").trim().toLowerCase();
	return flag?.trim() === "true" && (env === "development" || env === "test");
}
