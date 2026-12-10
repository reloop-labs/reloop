import { describe, expect, test } from "bun:test";
import { existsSync, readFileSync } from "node:fs";
import { join } from "node:path";
import { BusEvent } from "@reloop/bus";
import { checkHealth } from "@reloop/email/routes/landing/health.route";
import {
	formatFrom,
	sanitizeDisplayName,
	sanitizeSubject,
} from "@reloop/email/utils/address";
import {
	createLimiter,
	TimeoutError,
	withTimeout,
} from "@reloop/email/utils/concurrency";
import {
	allowDnsConfigSend,
	claimOnce,
	claimOtp,
	DNS_CONFIG_MAX_PER_RECIPIENT_HOUR,
	type ThrottleStore,
} from "@reloop/email/utils/dedup";
import {
	SEND_TIMEOUT_MS,
	smtpTransportOptions,
} from "@reloop/email/utils/email";
import {
	isReady,
	setReady,
	startWithRetry,
} from "@reloop/email/utils/readiness";
import { allowInsecureTls } from "@reloop/email/utils/tls";
import { makeWorkerCallback } from "@reloop/email/utils/worker";
// nodemailer's own parser: the same one MailComposer uses on the SMTP path
// and in the mail API, so this is what decides the real From address.
import addressparser from "nodemailer/lib/addressparser";

const SRC = join(import.meta.dir, "..", "src");

/** In-memory Redis with real SET NX semantics. */
function memoryStore(): ThrottleStore & { data: Map<string, string> } {
	const data = new Map<string, string>();
	return {
		data,
		async setIfAbsent(key, value) {
			if (data.has(key)) return false;
			data.set(key, String(value));
			return true;
		},
		async get<T>(key: string) {
			return data.get(key) as T | undefined;
		},
		async set(key, value) {
			data.set(key, String(value));
		},
		async delete(key) {
			data.delete(key);
		},
		async incrementWithTtl(key) {
			const next = Number(data.get(key) ?? 0) + 1;
			data.set(key, String(next));
			return next;
		},
	};
}

describe("email.send_test relay is gone", () => {
	test("no subscriber file and no registration", () => {
		expect(
			existsSync(join(SRC, "subscribers", "test-email.subscriber.ts")),
		).toBe(false);
		const index = readFileSync(join(SRC, "subscribers", "index.ts"), "utf8");
		expect(index).not.toContain("TestEmail");
	});

	test("dead payment.failed / trial.ending handlers are gone", () => {
		const billing = readFileSync(
			join(SRC, "subscribers", "billing.subscriber.ts"),
			"utf8",
		);
		expect(billing).not.toContain("PAYMENT_FAILED");
		expect(billing).not.toContain("TRIAL_ENDING");
	});

	test("no subscriber builds a From header by string interpolation", () => {
		for (const file of [
			"auth",
			"organization",
			"export",
			"startup",
			"dedicated-ip",
			"reputation",
			"billing",
			"domain",
			"api-key",
		]) {
			const src = readFileSync(
				join(SRC, "subscribers", `${file}.subscriber.ts`),
				"utf8",
			);
			expect(src).not.toMatch(/from:\s*`/);
		}
	});
});

describe("From display names cannot inject headers or change the address", () => {
	const addr = "invites@reloop.sh";
	const malicious = [
		"Bob <ceo@bank.com>",
		'Evil" <attacker@evil.com>, "x',
		"Eve\r\nBcc: victim@example.com",
		"Eve\nX-Injected: 1",
		"a, b@evil.com",
		"Mallory\\",
		"Line\u2028Sep",
	];

	for (const name of malicious) {
		test(JSON.stringify(name), () => {
			const from = formatFrom(`${name} via Reloop`, addr);
			expect(from).not.toMatch(/[\r\n\u2028]/);
			const parsed = addressparser(from);
			expect(parsed).toHaveLength(1);
			expect((parsed[0] as { address?: string } | undefined)?.address).toBe(
				addr,
			);
			// The mail API takes the first <…> as the address.
			expect(from.match(/<([^>]+)>/)?.[1]).toBe(addr);
		});
	}

	test("plain and non-ASCII names stay readable", () => {
		expect(formatFrom("Acme, Inc. via Reloop", addr)).toBe(
			`"Acme, Inc. via Reloop" <${addr}>`,
		);
		const parsed = addressparser(formatFrom("Zoë 株式会社", addr));
		expect((parsed[0] as { name?: string } | undefined)?.name).toBe(
			"Zoë 株式会社",
		);
		expect((parsed[0] as { address?: string } | undefined)?.address).toBe(addr);
	});

	test("names are length-capped", () => {
		expect(Array.from(sanitizeDisplayName("x".repeat(5000))).length).toBe(120);
	});

	test("rejects a malformed address", () => {
		expect(() => formatFrom("x", "a@b.com>, c@d.com")).toThrow();
	});

	test("subjects lose CR/LF", () => {
		expect(sanitizeSubject("Join Evil\r\nBcc: x@y.z on Reloop")).toBe(
			"Join Evil Bcc: x@y.z on Reloop",
		);
	});
});

describe("TLS verification", () => {
	test("insecure TLS needs an explicit flag and a development NODE_ENV", () => {
		expect(allowInsecureTls(undefined, undefined)).toBe(false);
		expect(allowInsecureTls("staging", undefined)).toBe(false);
		expect(allowInsecureTls("development", undefined)).toBe(false);
		expect(allowInsecureTls(undefined, "true")).toBe(false);
		expect(allowInsecureTls("staging", "true")).toBe(false);
		expect(allowInsecureTls("production", "true")).toBe(false);
		expect(allowInsecureTls("development", "true")).toBe(true);
	});

	test("index.ts no longer disables TLS process-wide", () => {
		const index = readFileSync(join(SRC, "index.ts"), "utf8");
		expect(index).not.toContain("NODE_TLS_REJECT_UNAUTHORIZED");
	});

	test("SMTP verifies certs, requires STARTTLS with auth, and has timeouts", () => {
		const opts = smtpTransportOptions(
			{
				kind: "smtp",
				host: "smtp.acme.test",
				port: 587,
				secure: false,
				user: "u",
				pass: "p",
			},
			false,
		);
		expect(opts.requireTLS).toBe(true);
		expect(opts.tls?.rejectUnauthorized).toBe(true);
		expect(opts.connectionTimeout).toBeGreaterThan(0);
		expect(opts.socketTimeout).toBeGreaterThan(0);
		expect(opts.greetingTimeout).toBeGreaterThan(0);
	});
});

describe("send timeouts and bounded concurrency", () => {
	test("withTimeout rejects a hung promise", async () => {
		const hung = new Promise<never>(() => {});
		await expect(withTimeout(hung, 20, "send")).rejects.toBeInstanceOf(
			TimeoutError,
		);
		expect(SEND_TIMEOUT_MS).toBeLessThanOrEqual(30_000);
	});

	test("limiter caps holders and hands slots over in order", async () => {
		const limiter = createLimiter(2);
		await limiter.acquire();
		await limiter.acquire();
		let third = false;
		const p = limiter.acquire().then(() => {
			third = true;
		});
		await Bun.sleep(1);
		expect(third).toBe(false);
		limiter.release();
		await p;
		expect(third).toBe(true);
		expect(limiter.active).toBe(2);
	});

	test("one hung message does not block the next one", async () => {
		const handled: string[] = [];
		const cb = makeWorkerCallback(
			BusEvent.OTP_REQUESTED,
			async (payload) => {
				if (payload.otp === "hang") await new Promise(() => {});
				handled.push(payload.otp);
			},
			{ concurrency: 2, timeoutMs: 50 },
		);
		const msg = (otp: string) => ({
			email: "a@b.c",
			otp,
			type: "sign-in" as const,
		});
		// bus.subscribe awaits the callback before reading the next message.
		await cb(msg("hang"));
		await cb(msg("123456"));
		await Bun.sleep(5);
		expect(handled).toEqual(["123456"]);
		// The hung run times out and frees its slot, so the queue keeps moving.
		await cb(msg("hang"));
		await Bun.sleep(80);
		await cb(msg("654321"));
		await Bun.sleep(5);
		expect(handled).toEqual(["123456", "654321"]);
	});
});

describe("bus readiness", () => {
	test("retries until connected and only then reports ready", async () => {
		setReady(false);
		let calls = 0;
		const delays: number[] = [];
		const attempts = await startWithRetry(
			async () => {
				calls++;
				if (calls < 3) throw new Error("NATS down");
			},
			{
				initialDelayMs: 100,
				maxDelayMs: 1000,
				sleep: async (ms) => {
					expect(isReady()).toBe(false);
					delays.push(ms);
				},
			},
		);
		expect(attempts).toBe(3);
		expect(delays).toHaveLength(2);
		expect(delays[1]).toBeGreaterThan(delays[0] ?? 0);
		expect(isReady()).toBe(true);
	});

	test("/health is 503 until subscribed and hides errors", async () => {
		const notReady = await checkHealth(
			() => false,
			async () => true,
		);
		expect(notReady.httpStatus).toBe(503);
		expect(notReady.body.status).toBe("NOT_READY");

		const down = await checkHealth(
			() => true,
			async () => {
				throw new Error("secret internal detail");
			},
		);
		expect(down.httpStatus).toBe(503);
		expect(JSON.stringify(down.body)).not.toContain("secret");

		const up = await checkHealth(
			() => true,
			async () => true,
		);
		expect(up.httpStatus).toBe(200);
	});
});

describe("atomic dedup", () => {
	test("concurrent duplicates: exactly one claim wins", async () => {
		const store = memoryStore();
		const results = await Promise.all(
			Array.from({ length: 10 }, () =>
				claimOnce("email:welcome:a@b.c", 60, store),
			),
		);
		expect(results.filter(Boolean)).toHaveLength(1);
		expect(store.data.get("email:welcome:a@b.c")).toBe("1");
	});

	test("fails open when Redis errors", async () => {
		const store = memoryStore();
		store.setIfAbsent = async () => {
			throw new Error("redis down");
		};
		expect(await claimOnce("k", 60, store)).toBe(true);
	});

	test("OTP: same code once, new code always, code never stored in clear", async () => {
		const store = memoryStore();
		const key = "email:otp:a@b.c:sign-in";
		const first = await Promise.all([
			claimOtp(key, "012345", 60, store),
			claimOtp(key, "012345", 60, store),
		]);
		expect(first.filter(Boolean)).toHaveLength(1);
		expect(await claimOtp(key, "999999", 60, store)).toBe(true);
		expect(await claimOtp(key, "999999", 60, store)).toBe(false);
		expect(store.data.get(key)).not.toContain("999999");
	});

	test("DNS config mail is throttled per recipient", async () => {
		const store = memoryStore();
		expect(await allowDnsConfigSend("v@x.com", "a.com", store)).toBe(true);
		expect(await allowDnsConfigSend("V@x.com", "a.com", store)).toBe(false);
		let allowed = 1;
		for (let i = 0; i < 20; i++) {
			if (await allowDnsConfigSend("v@x.com", `d${i}.com`, store)) allowed++;
		}
		expect(allowed).toBe(DNS_CONFIG_MAX_PER_RECIPIENT_HOUR);
	});
});
