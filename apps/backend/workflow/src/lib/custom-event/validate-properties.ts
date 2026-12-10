import type * as schema from "@reloop/db/schema";

type PropertyDef = typeof schema.customEventProperty.$inferSelect;

/**
 * Track properties are copied into the context of every enrollment the event
 * starts, so their size is capped. Undeclared keys are still allowed.
 */
export const MAX_TRACK_PROPERTY_KEYS = 100;
export const MAX_TRACK_PROPERTY_KEY_LENGTH = 128;
export const MAX_TRACK_PROPERTIES_BYTES = 16 * 1024;
/** Nesting levels below the top-level object (`{a: {b: 1}}` is depth 1). */
export const MAX_TRACK_PROPERTY_DEPTH = 3;

/** First size problem with `properties`, or null when it fits the caps. */
export function trackPropertiesSizeProblem(
	properties: Record<string, unknown>,
): string | null {
	const keys = Object.keys(properties);
	if (keys.length > MAX_TRACK_PROPERTY_KEYS) {
		return `Send at most ${MAX_TRACK_PROPERTY_KEYS} properties.`;
	}
	const longKey = keys.find((k) => k.length > MAX_TRACK_PROPERTY_KEY_LENGTH);
	if (longKey !== undefined) {
		return `Property names can be at most ${MAX_TRACK_PROPERTY_KEY_LENGTH} characters.`;
	}
	// Iterative so a deeply nested body can't overflow the stack.
	const stack: { value: unknown; depth: number }[] = keys.map((k) => ({
		value: properties[k],
		depth: 0,
	}));
	while (stack.length > 0) {
		const { value, depth } = stack.pop() as { value: unknown; depth: number };
		if (value === null || typeof value !== "object") continue;
		if (depth >= MAX_TRACK_PROPERTY_DEPTH) {
			return `Properties can be nested at most ${MAX_TRACK_PROPERTY_DEPTH} levels deep.`;
		}
		for (const child of Object.values(value as Record<string, unknown>)) {
			stack.push({ value: child, depth: depth + 1 });
		}
	}
	const bytes = Buffer.byteLength(JSON.stringify(properties), "utf8");
	if (bytes > MAX_TRACK_PROPERTIES_BYTES) {
		return `Properties can be at most ${MAX_TRACK_PROPERTIES_BYTES / 1024} KB in total.`;
	}
	return null;
}

export function validateTrackProperties(params: {
	defs: PropertyDef[];
	properties: Record<string, unknown> | undefined;
}):
	| {
			ok: true;
			normalized: Record<string, unknown>;
	  }
	| {
			ok: false;
			error: string;
	  } {
	const input = params.properties ?? {};
	const sizeProblem = trackPropertiesSizeProblem(input);
	if (sizeProblem) return { ok: false, error: sizeProblem };
	const normalized: Record<string, unknown> = { ...input };

	for (const def of params.defs) {
		let value = normalized[def.name];
		if (value === undefined || value === null || value === "") {
			if (def.defaultValue != null && def.defaultValue !== "") {
				value = coerceDefault(def.propertyType, def.defaultValue);
				normalized[def.name] = value;
			} else if (def.required) {
				return {
					ok: false,
					error: `Missing required property "${def.name}".`,
				};
			} else {
				continue;
			}
		}

		const typeCheck = checkType(def.propertyType, value);
		if (!typeCheck.ok) {
			return {
				ok: false,
				error: `Property "${def.name}" ${typeCheck.error}`,
			};
		}
		normalized[def.name] = typeCheck.value;
	}

	return { ok: true, normalized };
}

function coerceDefault(
	type: "string" | "number" | "boolean",
	raw: string,
): unknown {
	if (type === "number") {
		const n = Number(raw);
		return Number.isFinite(n) ? n : raw;
	}
	if (type === "boolean") {
		if (raw === "true" || raw === "1") return true;
		if (raw === "false" || raw === "0") return false;
		return raw;
	}
	return raw;
}

function checkType(
	type: "string" | "number" | "boolean",
	value: unknown,
): { ok: true; value: unknown } | { ok: false; error: string } {
	if (type === "string") {
		if (typeof value !== "string") {
			return { ok: false, error: "must be a string." };
		}
		return { ok: true, value };
	}
	if (type === "number") {
		if (typeof value === "number" && Number.isFinite(value)) {
			return { ok: true, value };
		}
		if (typeof value === "string" && value.trim() !== "") {
			const n = Number(value);
			if (Number.isFinite(n)) return { ok: true, value: n };
		}
		return { ok: false, error: "must be a number." };
	}
	// boolean
	if (typeof value === "boolean") return { ok: true, value };
	if (value === "true" || value === 1 || value === "1")
		return { ok: true, value: true };
	if (value === "false" || value === 0 || value === "0")
		return { ok: true, value: false };
	return { ok: false, error: "must be a boolean." };
}
