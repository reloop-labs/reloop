/**
 * DNS rebinding: the SMTP host is resolved and vetted once, and the client
 * connects to that vetted IP (name kept for TLS SNI/certificate checks). A
 * second DNS answer pointing at 127.0.0.1 must never be used.
 */
import { afterEach, describe, expect, spyOn, test } from "bun:test";
import dns from "node:dns";
import { testSmtpConnection } from "@reloop/domain/lib/smtp-provider";
import nodemailer from "nodemailer";

const ORIGINAL_SELF_HOSTED = process.env.SELF_HOSTED;
const PUBLIC_IP = "93.184.216.34";

type LookupAnswer = { address: string; family: number }[];

function stubDns(answers: LookupAnswer[]) {
	let call = 0;
	return spyOn(dns.promises, "lookup").mockImplementation((async () => {
		const answer = answers[Math.min(call, answers.length - 1)];
		call++;
		return answer;
	}) as unknown as typeof dns.promises.lookup);
}

function stubTransport() {
	const options: Record<string, unknown>[] = [];
	const spy = spyOn(nodemailer, "createTransport").mockImplementation(((
		opts: Record<string, unknown>,
	) => {
		options.push(opts);
		return { verify: async () => true, close: () => {} };
	}) as unknown as typeof nodemailer.createTransport);
	return { spy, options };
}

const config = {
	host: "smtp.rebind.example",
	port: 587,
	security: "starttls" as const,
	username: "user",
	password: "pw",
};

afterEach(() => {
	if (ORIGINAL_SELF_HOSTED === undefined) delete process.env.SELF_HOSTED;
	else process.env.SELF_HOSTED = ORIGINAL_SELF_HOSTED;
});

describe("SMTP relay DNS rebinding", () => {
	test("connects to the vetted IP even if DNS later answers 127.0.0.1", async () => {
		delete process.env.SELF_HOSTED;
		const lookup = stubDns([
			[{ address: PUBLIC_IP, family: 4 }],
			[{ address: "127.0.0.1", family: 4 }],
		]);
		const transport = stubTransport();
		try {
			expect(await testSmtpConnection(config)).toBeNull();
			// Resolved exactly once; the client never re-resolves the name.
			expect(lookup).toHaveBeenCalledTimes(1);
			const opts = transport.options[0] as {
				host: string;
				tls: { servername: string };
			};
			expect(opts.host).toBe(PUBLIC_IP);
			expect(opts.tls.servername).toBe("smtp.rebind.example");
		} finally {
			lookup.mockRestore();
			transport.spy.mockRestore();
		}
	});

	test("refuses a host whose answers include 127.0.0.1", async () => {
		delete process.env.SELF_HOSTED;
		const lookup = stubDns([
			[
				{ address: PUBLIC_IP, family: 4 },
				{ address: "127.0.0.1", family: 4 },
			],
		]);
		const transport = stubTransport();
		try {
			await expect(testSmtpConnection(config)).rejects.toThrow(
				"SMTP host not allowed",
			);
			expect(transport.options).toHaveLength(0);
		} finally {
			lookup.mockRestore();
			transport.spy.mockRestore();
		}
	});
});
