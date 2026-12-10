import type dns from "node:dns";
import http from "node:http";
import https from "node:https";
import net from "node:net";
import { URL } from "node:url";
import { WEBHOOK_HTTP_TIMEOUT_MS } from "./constants";
import {
	isSsrfPrivateAllowedByEnv,
	type ResolvedTarget,
	resolvePublicTarget,
} from "./ssrf";

export type WebhookHttpResult = {
	status: number;
	headers: Record<string, string>;
	body: string;
	bodyBuffer: Buffer;
	durationMs: number;
	resolved: ResolvedTarget;
};

export type WebhookHttpError = {
	kind: "ssrf" | "network" | "timeout";
	message: string;
	durationMs: number;
	resolved?: ResolvedTarget;
};

export type PinnedRequestInput = {
	url: string;
	method?: "GET" | "HEAD" | "POST";
	headers?: Record<string, string>;
	body?: string;
	/**
	 * Wall-clock budget for the whole exchange (connect, headers and body),
	 * not just socket idle time, so a slow-drip server cannot hold a worker.
	 */
	timeoutMs?: number;
	allowHttp?: boolean;
	/** Defaults to `isSsrfPrivateAllowedByEnv()` (SSRF_ALLOW_PRIVATE opt-out). */
	allowPrivate?: boolean;
	/** Response body cap. Defaults to {@link PINNED_DEFAULT_MAX_BYTES}. */
	maxBytes?: number;
	/**
	 * What to do when the body exceeds `maxBytes`: reject (default) or stop
	 * reading and resolve with the first `maxBytes` bytes.
	 */
	onOverflow?: "error" | "truncate";
	/**
	 * Destination ports allowed. Defaults to 80 and 443 so a customer URL
	 * cannot probe arbitrary services (Redis, SMTP, admin ports) on a public
	 * host. `"any"` lifts the restriction; so does the SSRF_ALLOW_PRIVATE
	 * local-dev opt-out.
	 */
	allowedPorts?: readonly number[] | "any";
};

export type PinnedTransport = (
	input: PinnedRequestInput,
) => Promise<WebhookHttpResult>;

/** Ports a customer URL may target unless the caller widens the list. */
export const PINNED_DEFAULT_ALLOWED_PORTS: readonly number[] = [80, 443];

/** Default response cap for `requestPinned` when the caller sets none. */
export const PINNED_DEFAULT_MAX_BYTES = 10 * 1024 * 1024;

/** Webhook response bodies are only stored truncated; read at most this. */
export const WEBHOOK_RESPONSE_MAX_BYTES = 64 * 1024;

function httpError(err: WebhookHttpError): Error & WebhookHttpError {
	return Object.assign(new Error(err.message), err);
}

/**
 * Make one HTTP request to a customer-controlled URL.
 *
 * The host is resolved once, every address is checked, and the socket
 * connects to that validated IP (TLS SNI and Host keep the original name),
 * so DNS rebinding between check and connect is impossible. Redirects are
 * never followed: a 3xx comes back as-is, and a caller that follows it must
 * call `requestPinned` again for the new URL so the hop is re-validated.
 */
export async function requestPinned(
	input: PinnedRequestInput,
): Promise<WebhookHttpResult> {
	const timeoutMs = input.timeoutMs ?? WEBHOOK_HTTP_TIMEOUT_MS;
	const maxBytes = input.maxBytes ?? PINNED_DEFAULT_MAX_BYTES;
	const method = input.method ?? "GET";
	const envOptOut = isSsrfPrivateAllowedByEnv();
	const allowPrivate = input.allowPrivate ?? envOptOut;
	const start = Date.now();
	const elapsed = (): number => Date.now() - start;

	let parsed: URL;
	try {
		parsed = new URL(input.url);
	} catch {
		throw httpError({
			kind: "network",
			message: "Invalid URL",
			durationMs: elapsed(),
		});
	}

	if (
		parsed.protocol !== "https:" &&
		!(input.allowHttp && parsed.protocol === "http:")
	) {
		throw httpError({
			kind: "ssrf",
			message: "Only HTTPS URLs are allowed",
			durationMs: elapsed(),
		});
	}

	const port =
		parsed.port !== ""
			? Number(parsed.port)
			: parsed.protocol === "https:"
				? 443
				: 80;
	const allowedPorts = envOptOut
		? "any"
		: (input.allowedPorts ?? PINNED_DEFAULT_ALLOWED_PORTS);
	if (allowedPorts !== "any" && !allowedPorts.includes(port)) {
		throw httpError({
			kind: "ssrf",
			message: `Outbound request to port ${port} is blocked (allowed: ${allowedPorts.join(", ")})`,
			durationMs: elapsed(),
		});
	}

	let resolved: ResolvedTarget;
	try {
		resolved = await resolvePublicTarget(parsed.hostname, { allowPrivate });
	} catch (e) {
		// Blocked targets and DNS failures both surface as kind "ssrf".
		const message = e instanceof Error ? e.message : String(e);
		throw httpError({ kind: "ssrf", message, durationMs: elapsed() });
	}

	const lib = parsed.protocol === "https:" ? https : http;
	const body = input.body ?? "";

	return new Promise<WebhookHttpResult>((resolve, reject) => {
		let settled = false;
		const finish = (
			outcome:
				| { ok: true; value: WebhookHttpResult }
				| { ok: false; error: Error },
		): void => {
			if (settled) return;
			settled = true;
			clearTimeout(deadline);
			if (outcome.ok) resolve(outcome.value);
			else reject(outcome.error);
		};
		const fail = (kind: WebhookHttpError["kind"], message: string): void =>
			finish({
				ok: false,
				error: httpError({ kind, message, durationMs: elapsed(), resolved }),
			});

		const req = lib.request(
			{
				protocol: parsed.protocol,
				hostname: resolved.pinnedIp,
				port,
				path: `${parsed.pathname}${parsed.search}`,
				method,
				headers: {
					...input.headers,
					Host: parsed.host,
					...(method === "POST"
						? { "Content-Length": Buffer.byteLength(body) }
						: {}),
				},
				// Pin DNS to the IP we already validated (anti rebinding). Must
				// honour `all: true`, which newer Node passes for happy eyeballs.
				lookup: ((
					_hostname: string,
					options: { all?: boolean },
					callback: (...args: unknown[]) => void,
				) => {
					if (options?.all) {
						callback(null, [
							{ address: resolved.pinnedIp, family: resolved.family },
						]);
					} else {
						callback(null, resolved.pinnedIp, resolved.family);
					}
				}) as unknown as typeof dns.lookup,
				// TLS SNI must be the original hostname, not the IP.
				servername: net.isIP(parsed.hostname.replace(/^\[|\]$/g, ""))
					? undefined
					: parsed.hostname,
				timeout: timeoutMs,
			},
			(res) => {
				const headers: Record<string, string> = {};
				for (const [k, v] of Object.entries(res.headers)) {
					if (v === undefined) continue;
					headers[k] = Array.isArray(v) ? v.join(", ") : v;
				}
				const chunks: Buffer[] = [];
				let total = 0;
				const done = (): void => {
					const bodyBuffer = Buffer.concat(chunks);
					finish({
						ok: true,
						value: {
							status: res.statusCode ?? 0,
							headers,
							body: bodyBuffer.toString("utf8"),
							bodyBuffer,
							durationMs: elapsed(),
							resolved,
						},
					});
				};
				const overflow = (): void => {
					if (input.onOverflow === "truncate") {
						done();
					} else {
						fail("network", `Response exceeds ${maxBytes} bytes`);
					}
					res.destroy();
				};

				// Reject early on an honest oversized Content-Length.
				const declared = Number(res.headers["content-length"]);
				if (
					input.onOverflow !== "truncate" &&
					Number.isFinite(declared) &&
					declared > maxBytes
				) {
					overflow();
					return;
				}

				res.on("data", (chunk: Buffer) => {
					if (settled) return;
					const room = maxBytes - total;
					if (chunk.byteLength > room) {
						if (room > 0) chunks.push(chunk.subarray(0, room));
						total = maxBytes;
						overflow();
						return;
					}
					total += chunk.byteLength;
					chunks.push(chunk);
				});
				res.on("end", done);
				res.on("error", (e: Error) => fail("network", e.message));
			},
		);

		// Overall deadline; `timeout` above only catches an idle socket.
		const deadline = setTimeout(() => {
			fail("timeout", `Request timed out after ${timeoutMs}ms`);
			req.destroy();
		}, timeoutMs);

		req.on("timeout", () => {
			fail("timeout", `Request timed out after ${timeoutMs}ms`);
			req.destroy();
		});

		req.on("error", (e) => fail("network", e.message));

		if (method === "POST") req.write(body);
		req.end();
	});
}

/**
 * POST JSON to a customer webhook URL with DNS resolution pinned to a
 * pre-validated public IP (mitigates DNS rebinding TOCTOU).
 *
 * Webhooks always require https, a public address and port 80/443. The only
 * way to target a local receiver is the SSRF_ALLOW_PRIVATE=true local-dev
 * opt-out (see `isSsrfPrivateAllowedByEnv`). The response body is read up to
 * {@link WEBHOOK_RESPONSE_MAX_BYTES} and truncated beyond that, so a large
 * reply never turns a successful 2xx into a failure.
 */
export async function postWebhook(input: {
	url: string;
	headers: Record<string, string>;
	body: string;
	timeoutMs?: number;
	/**
	 * @deprecated Ignored. Callers used to pass `NODE_ENV === "development"`,
	 * which silently disabled SSRF protection whenever NODE_ENV was unset or
	 * wrong. Use SSRF_ALLOW_PRIVATE=true for local development instead.
	 */
	allowHttp?: boolean;
	/** @deprecated Ignored; see `allowHttp`. */
	allowPrivate?: boolean;
}): Promise<WebhookHttpResult> {
	const devOptOut = isSsrfPrivateAllowedByEnv();
	try {
		return await requestPinned({
			url: input.url,
			headers: input.headers,
			body: input.body,
			timeoutMs: input.timeoutMs,
			method: "POST",
			allowHttp: devOptOut,
			allowPrivate: devOptOut,
			maxBytes: WEBHOOK_RESPONSE_MAX_BYTES,
			onOverflow: "truncate",
		});
	} catch (e) {
		if (e instanceof Error && e.message === "Only HTTPS URLs are allowed") {
			e.message = "Only HTTPS webhook URLs are allowed";
		}
		throw e;
	}
}
