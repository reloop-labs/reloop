import { describe, expect, test } from "bun:test";
import type {
	PinnedRequestInput,
	PinnedTransport,
} from "@reloop/webhook-delivery";
import {
	ATTACHMENT_FETCH_CONCURRENCY,
	createUploadServiceStore,
	materializeAttachments,
	type SendAttachment,
} from "../src/lib/resolve-attachments";

const KB = 1024;
const key = (n: number) => `uploads/2026/08/file${n}.pdf`;

/** Upload store serving `size` bytes per key, recording the caps it got. */
function sizedStore(size: number) {
	const caps: Array<number | undefined> = [];
	return {
		caps,
		store: {
			get: async (_key: string, maxBytes?: number) => {
				caps.push(maxBytes);
				if (maxBytes !== undefined && size > maxBytes) {
					throw new Error(`Attachment exceeds ${maxBytes} bytes (${size})`);
				}
				return Buffer.alloc(size);
			},
		},
	};
}

describe("combined plan limit covers path attachments", () => {
	test("two path files each under the limit but over it together are 413", async () => {
		const { store } = sizedStore(600 * KB);
		await expect(
			materializeAttachments(
				[
					{ filename: "a.pdf", path: key(1) },
					{ filename: "b.pdf", path: key(2) },
				],
				store,
				undefined,
				{ maxBytes: 1024 * KB, planId: "free" },
			),
		).rejects.toMatchObject({ status: 413 });
	});

	test("path fetches are capped at what inline content left of the budget", async () => {
		const { store, caps } = sizedStore(200 * KB);
		const inline = Buffer.alloc(900 * KB).toString("base64");
		await expect(
			materializeAttachments(
				[
					{ filename: "inline.bin", content: inline },
					{ filename: "b.pdf", path: key(2) },
				],
				store,
				undefined,
				{ maxBytes: 1024 * KB, planId: "free" },
			),
		).rejects.toMatchObject({ status: 413 });
		expect(caps).toEqual([124 * KB]);
	});

	test("public URL fetches get the remaining budget, a deadline and no truncation", async () => {
		const seen: PinnedRequestInput[] = [];
		const transport: PinnedTransport = async (input) => {
			seen.push(input);
			return {
				status: 200,
				headers: {},
				body: "",
				bodyBuffer: Buffer.alloc(10),
				durationMs: 1,
				resolved: {
					hostname: "files.customer.org",
					pinnedIp: "1.1.1.1",
					allIps: ["1.1.1.1"],
					family: 4,
				},
			};
		};
		await materializeAttachments(
			[
				{ filename: "a.txt", content: "!".repeat(100) },
				{ filename: "b.pdf", path: "https://files.customer.org/b.pdf" },
			],
			{ get: async () => Buffer.alloc(0) },
			transport,
			{ maxBytes: 1000, planId: "free" },
		);
		expect(seen[0]).toMatchObject({
			maxBytes: 900,
			onOverflow: "error",
			timeoutMs: expect.any(Number),
		});
	});

	test("fetches run with bounded concurrency", async () => {
		let inFlight = 0;
		let peak = 0;
		const store = {
			get: async () => {
				inFlight++;
				peak = Math.max(peak, inFlight);
				await Bun.sleep(5);
				inFlight--;
				return Buffer.alloc(1);
			},
		};
		const attachments: SendAttachment[] = Array.from(
			{ length: 12 },
			(_, i) => ({
				filename: `f${i}.pdf`,
				path: key(i),
			}),
		);
		const out = await materializeAttachments(attachments, store, undefined, {
			maxBytes: 1024 * KB,
		});
		expect(out).toHaveLength(12);
		expect(peak).toBeLessThanOrEqual(ATTACHMENT_FETCH_CONCURRENCY);
	});

	test("non-string content (nodemailer path/href objects) is rejected", async () => {
		for (const content of [
			{ path: "/etc/passwd" },
			{ href: "http://10.0.0.1/" },
		]) {
			await expect(
				materializeAttachments(
					[{ filename: "x.txt", content: content as unknown as string }],
					{ get: async () => Buffer.alloc(0) },
				),
			).rejects.toMatchObject({ status: 400 });
		}
	});
});

describe("upload service reads", () => {
	const auth = { internalSecret: "s", userId: "u", organizationId: "o" };

	test("stops reading past the cap even without Content-Length", async () => {
		let pulled = 0;
		const store = createUploadServiceStore({
			...auth,
			baseUrl: "http://upload.test",
			maxBytes: 1000,
			fetchImpl: (async () =>
				new Response(
					new ReadableStream({
						pull(controller) {
							pulled++;
							controller.enqueue(new Uint8Array(400));
							if (pulled > 50) controller.close();
						},
					}),
				)) as unknown as typeof fetch,
		});
		await expect(store.get(key(1))).rejects.toThrow(/exceeds 1000 bytes/);
		expect(pulled).toBeLessThan(10);
	});

	test("rejects on Content-Length before reading, honours a lower per-read cap", async () => {
		const store = createUploadServiceStore({
			...auth,
			baseUrl: "http://upload.test",
			maxBytes: 1000,
			fetchImpl: (async () =>
				new Response("x".repeat(600), {
					headers: { "content-length": "600" },
				})) as unknown as typeof fetch,
		});
		await expect(store.get(key(1))).resolves.toHaveLength(600);
		await expect(store.get(key(1), 500)).rejects.toThrow(/exceeds 500 bytes/);
	});

	test("never follows redirects and always sets a deadline", async () => {
		let init: RequestInit | undefined;
		const store = createUploadServiceStore({
			...auth,
			baseUrl: "http://upload.test",
			fetchImpl: (async (_url: string, i?: RequestInit) => {
				init = i;
				return new Response("ok");
			}) as unknown as typeof fetch,
		});
		await store.get(key(1));
		expect(init?.redirect).toBe("error");
		expect(init?.signal).toBeInstanceOf(AbortSignal);
	});
});
