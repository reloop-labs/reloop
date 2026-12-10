import { describe, expect, test } from "bun:test";
import {
	CsvExportUpload,
	deleteExpiredExports,
	MIN_PART_BYTES,
} from "@be/contacts/lib/export-storage";
import {
	assertExportAllowed,
	isRestrictedApiKey,
} from "@be/contacts/lib/restricted-key";
import { decideExportDownloadAccess } from "@be/contacts/routes/contact/export-contacts/export-download.access";
import { acquireExportLock } from "@be/contacts/routes/contact/export-contacts/export-lock";
import {
	csvEscape,
	toCsvLine,
} from "@be/contacts/routes/contact/export-contacts/export-query";
import type { AuthContext } from "@reloop/auth/middleware";
import type { ApiKeyScope } from "@reloop/db/api-key-scope";

describe("CSV formula injection", () => {
	test("cells that spreadsheets would evaluate are prefixed with a quote", () => {
		expect(csvEscape('=HYPERLINK("http://evil","x")')).toBe(
			`"'=HYPERLINK(""http://evil"",""x"")"`,
		);
		expect(csvEscape("+1+1")).toBe(`"'+1+1"`);
		expect(csvEscape("-2+3")).toBe(`"'-2+3"`);
		expect(csvEscape("@SUM(A1)")).toBe(`"'@SUM(A1)"`);
		expect(csvEscape("\t=1")).toBe(`"'\t=1"`);
		expect(csvEscape("\r=1")).toBe(`"'\r=1"`);
	});

	test("ordinary values are unchanged", () => {
		expect(csvEscape("Bob")).toBe(`"Bob"`);
		expect(csvEscape("a=b")).toBe(`"a=b"`);
		expect(csvEscape(null)).toBe(`""`);
		const line = toCsvLine({
			email: "bob@x.com",
			firstName: "=cmd",
			lastName: null,
			status: "subscribed",
			createdAt: new Date("2026-01-01T00:00:00Z"),
			updatedAt: new Date("2026-01-01T00:00:00Z"),
		});
		expect(line).toBe(
			`"bob@x.com","'=cmd","","subscribed","2026-01-01T00:00:00.000Z","2026-01-01T00:00:00.000Z"`,
		);
	});
});

const RESTRICTED: ApiKeyScope = {
	restricted: true,
	entries: [{ domain: "a.com", email: null, domainDeleted: false }],
};
const OPEN: ApiKeyScope = { restricted: false, entries: [] };

describe("restricted API keys cannot export", () => {
	const load = async (id: string) =>
		id === "k_restricted" ? RESTRICTED : OPEN;

	test("export endpoints refuse a restricted key with 403", async () => {
		const error = await assertExportAllowed(
			{ authType: "apikey", apiKeyId: "k_restricted" },
			load,
		).catch((e: { status?: number }) => e);
		expect((error as { status?: number }).status).toBe(403);
	});

	test("unrestricted keys and sessions may export", async () => {
		expect(
			await isRestrictedApiKey(
				{ authType: "apikey", apiKeyId: "k_open" },
				load,
			),
		).toBe(false);
		expect(await isRestrictedApiKey({ authType: "session" }, load)).toBe(false);
	});

	test("download refuses a restricted key of the same organization", async () => {
		const ctx: AuthContext = {
			userId: "u",
			organizationId: "org",
			platformRole: null,
			authType: "apikey",
			apiKeyId: "k_restricted",
		};
		const decide = (c: AuthContext) =>
			decideExportDownloadAccess({
				ctx: c,
				organizationId: "org",
				isMember: async () => true,
				isRestrictedKey: async (id) => (await load(id)).restricted,
			});
		expect(await decide(ctx)).toBe("forbidden");
		expect(await decide({ ...ctx, apiKeyId: "k_open" })).toBe("allow");
	});
});

describe("export single-flight lock", () => {
	test("is atomic: of parallel requests exactly one gets the lock", async () => {
		const held = new Set<string>();
		const store = {
			// Models Redis SET NX: check-and-set happens in one step.
			setIfAbsent: async (key: string) => {
				if (held.has(key)) return false;
				held.add(key);
				return true;
			},
		};
		const results = await Promise.all(
			Array.from({ length: 10 }, () => acquireExportLock("k", 60, store)),
		);
		expect(results.filter(Boolean).length).toBe(1);
	});
});

type Sent = { name: string; input: Record<string, unknown> };
function fakeS3(responses: (cmd: Sent) => unknown = () => ({})) {
	const sent: Sent[] = [];
	return {
		sent,
		client: {
			send: async (command: {
				constructor: { name: string };
				input: Record<string, unknown>;
			}) => {
				const entry = { name: command.constructor.name, input: command.input };
				sent.push(entry);
				return responses(entry);
			},
		} as never,
	};
}

describe("emailed export upload", () => {
	test("small files go up in one PutObject", async () => {
		const { sent, client } = fakeS3();
		const upload = new CsvExportUpload("exports/o/exp_1.csv", client, "b");
		await upload.write("a\n");
		await upload.complete();
		expect(sent.map((s) => s.name)).toEqual(["PutObjectCommand"]);
	});

	test("large files stream in bounded multipart parts", async () => {
		const { sent, client } = fakeS3((cmd) =>
			cmd.name === "CreateMultipartUploadCommand"
				? { UploadId: "up1" }
				: cmd.name === "UploadPartCommand"
					? { ETag: `e${cmd.input.PartNumber}` }
					: {},
		);
		const upload = new CsvExportUpload("exports/o/exp_1.csv", client, "b");
		const row = `${"x".repeat(1023)}\n`;
		for (let i = 0; i < 12 * 1024; i++) await upload.write(row); // ~12 MB
		await upload.complete();
		const parts = sent.filter((s) => s.name === "UploadPartCommand");
		expect(parts.length).toBe(3);
		for (const part of parts) {
			const size = (part.input.Body as Uint8Array).byteLength;
			expect(size).toBeLessThanOrEqual(MIN_PART_BYTES + row.length);
		}
		expect(sent.at(-1)?.name).toBe("CompleteMultipartUploadCommand");
	});

	test("a failed export aborts its multipart upload", async () => {
		const { sent, client } = fakeS3((cmd) =>
			cmd.name === "CreateMultipartUploadCommand"
				? { UploadId: "up1" }
				: { ETag: "e" },
		);
		const upload = new CsvExportUpload("exports/o/exp_1.csv", client, "b");
		await upload.write("x".repeat(MIN_PART_BYTES));
		await upload.abort();
		expect(sent.at(-1)?.name).toBe("AbortMultipartUploadCommand");
	});
});

describe("expired export cleanup", () => {
	test("deletes only contact export files older than the retention", async () => {
		const now = new Date("2026-12-11T00:00:00Z");
		const old = new Date("2026-12-01T00:00:00Z");
		const fresh = new Date("2026-12-10T00:00:00Z");
		const { sent, client } = fakeS3((cmd) =>
			cmd.name === "ListObjectsV2Command"
				? {
						Contents: [
							{ Key: "exports/org1/exp_old1.csv", LastModified: old },
							{ Key: "exports/org1/exp_new1.csv", LastModified: fresh },
							{ Key: "exports/other-thing.bin", LastModified: old },
						],
						IsTruncated: false,
					}
				: {},
		);
		const deleted = await deleteExpiredExports(
			8 * 24 * 60 * 60 * 1000,
			now,
			client,
			"b",
		);
		expect(deleted).toBe(1);
		const del = sent.find((s) => s.name === "DeleteObjectsCommand");
		expect(
			(del?.input.Delete as { Objects: Array<{ Key: string }> }).Objects,
		).toEqual([{ Key: "exports/org1/exp_old1.csv" }]);
	});
});
