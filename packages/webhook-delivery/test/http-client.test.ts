import { afterEach, beforeEach, describe, expect, spyOn, test } from "bun:test";
import dns from "node:dns";
import http from "node:http";
import type { AddressInfo } from "node:net";
import { postWebhook, requestPinned } from "../src/http-client";

type Handler = http.RequestListener;

/** Start a throwaway HTTP server on `host` and return its port + closer. */
async function startServer(
	handler: Handler,
	host = "127.0.0.1",
): Promise<{ port: number; close: () => Promise<void> }> {
	const server = http.createServer(handler);
	await new Promise<void>((resolve, reject) => {
		server.once("error", reject);
		server.listen(0, host, () => resolve());
	});
	const { port } = server.address() as AddressInfo;
	return {
		port,
		close: () =>
			new Promise<void>((resolve) => {
				server.closeAllConnections?.();
				server.close(() => resolve());
			}),
	};
}

const savedEnv = { ...process.env };
beforeEach(() => {
	delete process.env.SSRF_ALLOW_PRIVATE;
	process.env.NODE_ENV = "test";
});
afterEach(() => {
	process.env.SSRF_ALLOW_PRIVATE = savedEnv.SSRF_ALLOW_PRIVATE;
	if (savedEnv.SSRF_ALLOW_PRIVATE === undefined)
		delete process.env.SSRF_ALLOW_PRIVATE;
	process.env.NODE_ENV = savedEnv.NODE_ENV;
});

describe("requestPinned", () => {
	test("resolves bracketed IPv6 literal hosts without DNS", async () => {
		const srv = await startServer((_req, res) => {
			res.writeHead(200, { "Content-Type": "text/plain" });
			res.end("ok");
		}, "::1");
		try {
			const result = await requestPinned({
				url: `http://[::1]:${srv.port}/`,
				method: "GET",
				allowHttp: true,
				allowPrivate: true,
				allowedPorts: "any",
			});
			expect(result.status).toBe(200);
			expect(result.body).toBe("ok");
			expect(result.resolved.pinnedIp).toBe("::1");
			expect(result.resolved.family).toBe(6);
		} finally {
			await srv.close();
		}
	});

	test.each([
		"https://[::ffff:a9fe:a9fe]/latest/meta-data/",
		"https://[::ffff:169.254.169.254]/",
		"http://[::ffff:7f00:1]/",
		"http://[64:ff9b::a9fe:a9fe]/",
		"http://[2002:7f00:1::]/",
		"http://[::127.0.0.1]/",
		"http://2130706433/",
		"http://0x7f.1/",
		"http://0177.0.0.1/",
		"http://0/",
		"http://100.64.0.1/",
		"http://198.18.0.1/",
		"http://[fc00::1]/",
		"http://[fe80::1]/",
		"http://[ff02::1]/",
		"http://224.0.0.1/",
		"http://255.255.255.255/",
	])("blocks %s", async (url) => {
		await expect(
			requestPinned({ url, allowHttp: true, timeoutMs: 1000 }),
		).rejects.toMatchObject({ kind: "ssrf" });
	});

	test("blocks non-80/443 ports by default, even on public hosts", async () => {
		const lookup = spyOn(dns.promises, "lookup");
		try {
			await expect(
				requestPinned({ url: "https://1.1.1.1:6379/" }),
			).rejects.toMatchObject({ kind: "ssrf" });
			await expect(
				requestPinned({ url: "http://example.com:25/", allowHttp: true }),
			).rejects.toMatchObject({ kind: "ssrf" });
			// Rejected before any DNS work.
			expect(lookup).not.toHaveBeenCalled();
		} finally {
			lookup.mockRestore();
		}
	});

	test("allowedPorts widens the port list", async () => {
		const srv = await startServer((_req, res) => res.end("ok"));
		try {
			const ok = await requestPinned({
				url: `http://127.0.0.1:${srv.port}/`,
				allowHttp: true,
				allowPrivate: true,
				allowedPorts: [srv.port],
			});
			expect(ok.status).toBe(200);
		} finally {
			await srv.close();
		}
	});

	test("connects to the validated IP, not a fresh DNS answer", async () => {
		let hostHeader: string | undefined;
		const srv = await startServer((req, res) => {
			hostHeader = req.headers.host;
			res.end("pinned");
		});
		// First (and only) resolution says 127.0.0.1. A rebinding server would
		// answer differently next time; we must never ask again.
		const lookup = spyOn(dns.promises, "lookup").mockResolvedValue([
			{ address: "127.0.0.1", family: 4 },
		] as never);
		try {
			const result = await requestPinned({
				url: `http://rebind.example:${srv.port}/`,
				allowHttp: true,
				allowPrivate: true,
				allowedPorts: "any",
			});
			expect(result.body).toBe("pinned");
			expect(result.resolved.pinnedIp).toBe("127.0.0.1");
			expect(hostHeader).toBe(`rebind.example:${srv.port}`);
			expect(lookup).toHaveBeenCalledTimes(1);
		} finally {
			lookup.mockRestore();
			await srv.close();
		}
	});

	test("does not follow redirects", async () => {
		let hits = 0;
		const srv = await startServer((req, res) => {
			hits++;
			if (req.url === "/start") {
				res.writeHead(302, { location: "http://169.254.169.254/" });
				res.end();
				return;
			}
			res.end("followed");
		});
		try {
			const result = await requestPinned({
				url: `http://127.0.0.1:${srv.port}/start`,
				allowHttp: true,
				allowPrivate: true,
				allowedPorts: "any",
			});
			expect(result.status).toBe(302);
			expect(result.headers.location).toBe("http://169.254.169.254/");
			expect(hits).toBe(1);
		} finally {
			await srv.close();
		}
	});

	test("rejects bodies over maxBytes, or truncates when asked", async () => {
		const srv = await startServer((_req, res) => {
			// No Content-Length: the cap must hold on streamed bodies too.
			res.write("a".repeat(600));
			res.end("b".repeat(600));
		});
		const base = {
			url: `http://127.0.0.1:${srv.port}/`,
			allowHttp: true,
			allowPrivate: true,
			allowedPorts: "any" as const,
			maxBytes: 100,
		};
		try {
			await expect(requestPinned(base)).rejects.toMatchObject({
				kind: "network",
			});
			const truncated = await requestPinned({
				...base,
				onOverflow: "truncate",
			});
			expect(truncated.status).toBe(200);
			expect(truncated.bodyBuffer.byteLength).toBe(100);
		} finally {
			await srv.close();
		}
	});

	test("rejects early on an oversized Content-Length", async () => {
		const srv = await startServer((_req, res) => {
			res.writeHead(200, { "content-length": String(50 * 1024 * 1024) });
			res.write("x");
		});
		try {
			await expect(
				requestPinned({
					url: `http://127.0.0.1:${srv.port}/`,
					allowHttp: true,
					allowPrivate: true,
					allowedPorts: "any",
				}),
			).rejects.toMatchObject({ kind: "network" });
		} finally {
			await srv.close();
		}
	});

	test("timeout covers the whole exchange, not just socket idle time", async () => {
		let timer: ReturnType<typeof setInterval> | undefined;
		const srv = await startServer((_req, res) => {
			res.writeHead(200);
			// Drip a byte every 50ms: never idle, never finishes.
			timer = setInterval(() => res.write("."), 50);
			res.on("close", () => clearInterval(timer));
		});
		const start = Date.now();
		try {
			await expect(
				requestPinned({
					url: `http://127.0.0.1:${srv.port}/`,
					allowHttp: true,
					allowPrivate: true,
					allowedPorts: "any",
					timeoutMs: 300,
				}),
			).rejects.toMatchObject({ kind: "timeout" });
			expect(Date.now() - start).toBeLessThan(2000);
		} finally {
			clearInterval(timer);
			await srv.close();
		}
	});

	test("SSRF_ALLOW_PRIVATE=true opts a dev stack into local targets", async () => {
		const srv = await startServer((_req, res) => res.end("dev"));
		const url = `http://127.0.0.1:${srv.port}/`;
		try {
			await expect(
				requestPinned({ url, allowHttp: true }),
			).rejects.toMatchObject({ kind: "ssrf" });
			process.env.SSRF_ALLOW_PRIVATE = "true";
			const ok = await requestPinned({ url, allowHttp: true });
			expect(ok.body).toBe("dev");
			// Never in production.
			process.env.NODE_ENV = "production";
			await expect(
				requestPinned({ url, allowHttp: true }),
			).rejects.toMatchObject({ kind: "ssrf" });
		} finally {
			await srv.close();
		}
	});
});

describe("postWebhook", () => {
	test("ignores caller allowPrivate/allowHttp (NODE_ENV-derived flags)", async () => {
		const srv = await startServer((_req, res) => res.end("ok"));
		try {
			await expect(
				postWebhook({
					url: `http://127.0.0.1:${srv.port}/hook`,
					headers: {},
					body: "{}",
					allowHttp: true,
					allowPrivate: true,
				}),
			).rejects.toMatchObject({ kind: "ssrf" });
		} finally {
			await srv.close();
		}
	});

	test("truncates large responses instead of failing the delivery", async () => {
		process.env.SSRF_ALLOW_PRIVATE = "true";
		const srv = await startServer((_req, res) => {
			res.end("z".repeat(200 * 1024));
		});
		try {
			const result = await postWebhook({
				url: `http://127.0.0.1:${srv.port}/hook`,
				headers: { "content-type": "application/json" },
				body: "{}",
			});
			expect(result.status).toBe(200);
			expect(result.bodyBuffer.byteLength).toBe(64 * 1024);
		} finally {
			await srv.close();
		}
	});
});
