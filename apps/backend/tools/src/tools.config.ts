export const toolsConfig = {
	port: Number(process.env.PORT || "8026"),
	REDIS_URL: process.env.REDIS_URL || "redis://:reloop123@localhost:6379",
	NATS_URL: process.env.NATS_URL || "nats://localhost:4222",
	BASE_URL: process.env.BASE_URL || "https://local.reloop.sh",
	TESTER_EMAIL: process.env.TESTER_EMAIL || "",
	TESTER_DOMAIN: process.env.TESTER_DOMAIN || "",
	NODE_ENV: process.env.NODE_ENV || "development",
	OTEL_EXPORTER_OTLP_ENDPOINT: process.env.OTEL_EXPORTER_OTLP_ENDPOINT || "",
	OTEL_EXPORTER_OTLP_HEADERS: process.env.OTEL_EXPORTER_OTLP_HEADERS || "",
	TOOLS_GEMINI_API_KEY: process.env.TOOLS_GEMINI_API_KEY || "",
	/** Spamhaus Data Query Service key. Spamhaus refuses public zone queries from shared resolvers. */
	SPAMHAUS_DQS_KEY: process.env.SPAMHAUS_DQS_KEY || "",
	/** Comma-separated DNS servers for DNSBL lookups; empty uses the system resolver. */
	DNSBL_RESOLVERS: process.env.DNSBL_RESOLVERS || "",
	/**
	 * Shared secret other Reloop services send as `x-internal-secret`. Lets the
	 * inbox service push tester mail to `/deliverability-test/inject` without
	 * the anonymous per-IP limit and size cap.
	 */
	RELOOP_INTERNAL_SECRET: process.env.RELOOP_INTERNAL_SECRET || "",
	/** Global cap on Gemini rewrite calls per UTC day (the spend ceiling). */
	TOOLS_GEMINI_DAILY_LIMIT: Number(
		process.env.TOOLS_GEMINI_DAILY_LIMIT || "500",
	),
	/** Global cap on outbound DNS queries the anonymous tools may trigger per minute. */
	TOOLS_DNS_QUERIES_PER_MINUTE: Number(
		process.env.TOOLS_DNS_QUERIES_PER_MINUTE || "20000",
	),

	constants: {
		maxInputLength: 400,
		rateLimitMax: 60,
		rateLimitWindowSeconds: 60,
		heavyRateLimitMax: 10,
		pollRateLimitMax: 120,
		injectRateLimitMax: 20,
		/** Anonymous inject body cap; trusted internal callers get the larger one. */
		maxInjectBytes: 1024 * 1024, // 1 MB
		maxInternalInjectBytes: 10 * 1024 * 1024, // 10 MB
		/** Bun's default is 128 MB; nothing in this service needs more than this. */
		maxRequestBodyBytes: 11 * 1024 * 1024,
		/** Batch jobs running at once in this process, across all callers. */
		maxConcurrentBatchJobs: 3,
		testSessionTtlSeconds: 86400, // 24 hours
		maxSessionPerIpPerHour: 30,
		maxBatchAddresses: 1000,
		maxBatchCsvBytes: 512 * 1024, // 512 KB
		batchJobTtlSeconds: 3600, // 1 hour
		maxBatchJobsPerIpPerHour: 5,
	},
};
