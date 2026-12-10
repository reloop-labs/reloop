/**
 * send-test-event POSTs to a user-chosen URL from our servers. Its result
 * must not turn that into a read primitive: no response body, no raw
 * socket/TLS error text, private targets blocked unless development is set
 * explicitly, and the response read is size-capped.
 */
import { describe, expect, test } from "bun:test";
import type {
	PinnedRequestInput,
	WebhookHttpResult,
} from "@reloop/webhook-delivery";
import {
	deliverToEndpoint,
	TEST_EVENT_RESPONSE_MAX_BYTES,
} from "../src/routes/webhook/send-test-event/send-test-event.controllers";

const signed = {
	url: "https://example.com/hook",
	headers: { "Reloop-Id": "whev_test_1" },
	rawBody: "{}",
};

function respondWith(status: number, body: string) {
	const calls: PinnedRequestInput[] = [];
	const transport = async (
		input: PinnedRequestInput,
	): Promise<WebhookHttpResult> => {
		calls.push(input);
		return {
			status,
			headers: {},
			body,
			bodyBuffer: Buffer.from(body),
			durationMs: 12,
			resolved: { pinnedIp: "93.184.216.34", family: 4 },
		} as WebhookHttpResult;
	};
	return { calls, transport };
}

function failWith(kind: "ssrf" | "network" | "timeout", message: string) {
	return async (): Promise<WebhookHttpResult> => {
		throw Object.assign(new Error(message), { kind, message, durationMs: 3 });
	};
}

describe("deliverToEndpoint", () => {
	test("never returns the endpoint's response body", async () => {
		const { transport } = respondWith(200, "internal-metadata: secret-token");
		const result = await deliverToEndpoint(signed, { transport });
		expect(result.ok).toBe(true);
		expect(result.responseStatus).toBe(200);
		expect(result.durationMs).toBe(12);
		expect(result.responseBody).toBeNull();
	});

	test("non-2xx gives only the status in the summary", async () => {
		const { transport } = respondWith(500, "stack trace with secrets");
		const result = await deliverToEndpoint(signed, { transport });
		expect(result.ok).toBe(false);
		expect(result.responseBody).toBeNull();
		expect(result.error).toBe("Endpoint returned HTTP 500");
	});

	test("caps the response read and blocks private targets by default", async () => {
		const { calls, transport } = respondWith(204, "");
		await deliverToEndpoint(signed, { transport, nodeEnv: "production" });
		expect(calls[0]?.maxBytes).toBe(TEST_EVENT_RESPONSE_MAX_BYTES);
		expect(calls[0]?.allowPrivate).toBe(false);
		expect(calls[0]?.allowHttp).toBe(false);
		expect(calls[0]?.method).toBe("POST");
	});

	test("raw network and TLS error text is not returned", async () => {
		const refused = await deliverToEndpoint(signed, {
			transport: failWith("network", "connect ECONNREFUSED 10.0.0.5:6379"),
		});
		const tls = await deliverToEndpoint(signed, {
			transport: failWith("network", "self-signed certificate in chain"),
		});
		// Same generic message either way, so ports and services can't be told apart.
		expect(refused.error).toBe(tls.error);
		expect(refused.error).not.toContain("ECONNREFUSED");
		expect(refused.error).not.toContain("10.0.0.5");
		expect(refused.responseBody).toBeNull();
	});

	test("SSRF rejections don't echo the resolved address", async () => {
		const result = await deliverToEndpoint(signed, {
			transport: failWith(
				"ssrf",
				"Webhook URL resolves to a blocked address (169.254.169.254)",
			),
		});
		expect(result.error).not.toContain("169.254");
		expect(result.error).toContain("public HTTPS");
	});
});
