import { afterAll, beforeEach, describe, expect, spyOn, test } from "bun:test";
import { bus } from "@reloop/bus";
import { auditLogHook } from "../src/utils/audit-log";

// The audit entry is published, never sent: capture it instead.
const publish = spyOn(bus, "publish").mockResolvedValue(undefined);
afterAll(() => publish.mockRestore());
beforeEach(() => publish.mockClear());

const PEM = "-----BEGIN PRIVATE KEY-----\nMIIEv...\n-----END PRIVATE KEY-----";

describe("audit log never stores secrets", () => {
	test("DKIM private keys in the handler response are redacted", async () => {
		const createdAt = new Date("2026-01-01T00:00:00Z");
		await auditLogHook({ action: "created" })({
			// The hook sees the raw handler value, before the response schema
			// strips `privateKey`.
			response: {
				id: "domain_1",
				domain: "example.com",
				dnsRecords: [
					{ id: "dns_1", recordTypeName: "DKIM", privateKey: PEM, createdAt },
					{ id: "dns_2", recordTypeName: "SPF", private_key: PEM },
				],
			},
			set: { status: 201 },
			request: new Request("http://localhost/api/domain/v1/create", {
				method: "POST",
			}),
			body: { domain: "example.com" },
		});
		const payload = publish.mock.calls[0]?.[1] as unknown as {
			metadata: {
				dnsRecords: Array<Record<string, unknown>>;
				domain: string;
			};
		};
		expect(JSON.stringify(payload)).not.toContain("PRIVATE KEY");
		expect(payload.metadata.domain).toBe("example.com");
		expect(payload.metadata.dnsRecords[0]?.privateKey).toBe("[redacted]");
		expect(payload.metadata.dnsRecords[0]?.createdAt).toBe(createdAt);
		expect(payload.metadata.dnsRecords[1]?.private_key).toBe("[redacted]");
	});

	test("passwords in the request body are redacted", async () => {
		await auditLogHook({ action: "created", resourceType: "smtp_provider" })({
			response: { id: "smtp_1" },
			set: { status: 200 },
			request: new Request("http://localhost/api/domain/v1/smtp-providers", {
				method: "POST",
			}),
			body: { host: "smtp.example.com", password: "hunter2" },
		});
		const payload = publish.mock.calls[0]?.[1] as unknown as {
			requestDetails: { requestBody: Record<string, unknown> };
		};
		expect(payload.requestDetails.requestBody).toEqual({
			host: "smtp.example.com",
			password: "[redacted]",
		});
	});
});
