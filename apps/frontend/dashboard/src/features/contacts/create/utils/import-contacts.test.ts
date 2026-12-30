import { describe, expect, it, vi } from "vitest";
import { CONTACTS_PER_REQUEST, importContacts } from "./import-contacts";

const contacts = (count: number) =>
	Array.from({ length: count }, (_, i) => ({ email: `c${i}@example.com` }));

const ok = (result: Record<string, unknown>) =>
	Response.json({ updated: 0, skipped: 0, failed: 0, errors: [], ...result });

const limited = (retryAfter: string) =>
	new Response("{}", { status: 429, headers: { "retry-after": retryAfter } });

describe("importContacts", () => {
	it("sends many contacts per request and adds up the results", async () => {
		const request = vi
			.fn()
			.mockResolvedValueOnce(ok({ created: CONTACTS_PER_REQUEST }))
			.mockResolvedValueOnce(
				ok({
					created: 1,
					skipped: 1,
					failed: 1,
					errors: [{ index: 2, message: "/email is wrong" }],
				}),
			);
		const progress: number[] = [];

		const result = await importContacts(contacts(CONTACTS_PER_REQUEST + 3), {
			groupIds: ["grp_1"],
			onProgress: (done) => progress.push(done),
			request,
		});

		expect(request).toHaveBeenCalledTimes(2);
		const body = JSON.parse(request.mock.calls[1]?.[1].body);
		expect(body.contacts).toHaveLength(3);
		expect(body.contacts[0]).toEqual({
			email: `c${CONTACTS_PER_REQUEST}@example.com`,
			groupIds: ["grp_1"],
		});
		expect(progress).toEqual([CONTACTS_PER_REQUEST, CONTACTS_PER_REQUEST + 3]);
		expect(result).toEqual({
			created: CONTACTS_PER_REQUEST + 1,
			updated: 0,
			skipped: 1,
			failed: 1,
			firstError: `c${CONTACTS_PER_REQUEST + 2}@example.com: /email is wrong`,
		});
	});

	it("waits as long as the API asks and then sends the same contacts again", async () => {
		const request = vi
			.fn()
			.mockResolvedValueOnce(limited("30"))
			.mockResolvedValueOnce(ok({ created: 2 }));
		const wait = vi.fn().mockResolvedValue(undefined);

		const result = await importContacts(contacts(2), { request, wait });

		expect(wait).toHaveBeenCalledExactlyOnceWith(30_000);
		expect(request.mock.calls[1]).toEqual(request.mock.calls[0]);
		expect(result.created).toBe(2);
	});

	it("stops at an error instead of counting the contacts as skipped", async () => {
		const request = vi
			.fn()
			.mockResolvedValue(
				Response.json({ message: "Database down" }, { status: 500 }),
			);
		await expect(importContacts(contacts(2), { request })).rejects.toThrow(
			"Database down",
		);
	});

	it("gives up when the limit does not clear", async () => {
		const request = vi.fn().mockImplementation(async () => limited("1"));
		const wait = vi.fn().mockResolvedValue(undefined);
		await expect(
			importContacts(contacts(1), { request, wait }),
		).rejects.toThrow();
		expect(request).toHaveBeenCalledTimes(6);
	});
});
