import { describe, expect, test } from "bun:test";
import { validateTrackProperties } from "./validate-properties";

function def(overrides: {
	name: string;
	propertyType?: "string" | "number" | "boolean";
	required?: boolean;
	defaultValue?: string | null;
}) {
	return {
		id: `evtp_${overrides.name}`,
		eventId: "evt_1",
		organizationId: "org_1",
		name: overrides.name,
		propertyType: overrides.propertyType ?? "string",
		required: overrides.required ?? false,
		defaultValue: overrides.defaultValue ?? null,
		description: null,
		createdAt: new Date(),
		updatedAt: new Date(),
	};
}

describe("validateTrackProperties", () => {
	test("fills required defaults and coerces numbers", () => {
		const result = validateTrackProperties({
			defs: [
				def({ name: "plan", required: true, defaultValue: "free" }),
				def({ name: "seats", propertyType: "number" }),
			],
			properties: { seats: "3" },
		});
		expect(result.ok).toBe(true);
		if (result.ok) {
			expect(result.normalized).toEqual({ plan: "free", seats: 3 });
		}
	});

	test("rejects a missing required property", () => {
		const result = validateTrackProperties({
			defs: [def({ name: "plan", required: true })],
			properties: {},
		});
		expect(result.ok).toBe(false);
		if (!result.ok) {
			expect(result.error).toBe('Missing required property "plan".');
		}
	});

	test("caps how many, how big and how nested properties are", () => {
		const tooMany = Object.fromEntries(
			Array.from({ length: 101 }, (_, i) => [`k${i}`, i]),
		);
		const tooDeep = { a: { b: { c: { d: { e: 1 } } } } };
		const tooBig = { blob: "x".repeat(17 * 1024) };
		const longKey = { ["k".repeat(129)]: 1 };
		for (const properties of [tooMany, tooDeep, tooBig, longKey]) {
			const result = validateTrackProperties({ defs: [], properties });
			expect(result.ok).toBe(false);
		}
		const fits = validateTrackProperties({
			defs: [],
			properties: { a: { b: { c: 1 } }, list: [1, 2, 3] },
		});
		expect(fits.ok).toBe(true);
	});
});
