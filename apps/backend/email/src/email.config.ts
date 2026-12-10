import { allowInsecureTls } from "@reloop/email/utils/tls";

export const emailConfig = {
	PORT: Number(process.env.PORT || "8022"),
	NODE_ENV: process.env.NODE_ENV || "development",
	NATS_URL: process.env.NATS_URL || "nats://localhost:4222",
	/** Public site origin for links in emails. Set `BASE_URL=https://reloop.sh` in prod. */
	BASE_URL: (process.env.BASE_URL || "https://local.reloop.sh").replace(
		/\/$/,
		"",
	),
	REDIS_URL: process.env.REDIS_URL || "redis://:reloop123@localhost:6379",
	OTEL_EXPORTER_OTLP_ENDPOINT: process.env.OTEL_EXPORTER_OTLP_ENDPOINT || "",
	OTEL_EXPORTER_OTLP_HEADERS: process.env.OTEL_EXPORTER_OTLP_HEADERS || "",

	/**
	 * API key for the org that owns RELOOP_SENDER_DOMAIN. Used by
	 * reloop-email for all platform sends.
	 */
	RELOOP_API_KEY: process.env.RELOOP_API_KEY || "",

	/** System product mail From domain (auth OTP, billing, invites, …). */
	RELOOP_SENDER_DOMAIN: process.env.RELOOP_SENDER_DOMAIN || "",

	SMTP_HOST: process.env.SMTP_HOST || "",
	SMTP_PORT: Number(process.env.SMTP_PORT || "587"),
	SMTP_USER: process.env.SMTP_USER || "",
	SMTP_PASSWORD: process.env.SMTP_PASSWORD || "",
	SMTP_SECURE: process.env.SMTP_SECURE === "true",

	/**
	 * Dev-only escape hatch for self-signed certs (e.g. mkcert'd local.reloop.sh
	 * without NODE_EXTRA_CA_CERTS). Scoped to system-mail sends, and ignored
	 * unless NODE_ENV is explicitly development or test. TLS is verified by
	 * default everywhere else, including staging and unset NODE_ENV.
	 */
	EMAIL_INSECURE_SKIP_TLS_VERIFY: allowInsecureTls(
		process.env.NODE_ENV,
		process.env.EMAIL_INSECURE_SKIP_TLS_VERIFY,
	),

	MAILPIT_HOST: process.env.MAILPIT_HOST || "localhost",
	MAILPIT_PORT: Number(process.env.MAILPIT_PORT || "1025"),
};
