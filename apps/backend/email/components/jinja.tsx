/**
 * Jinja markers for compiling these react-email templates to MiniJinja.
 *
 * Normally every helper here is transparent: it returns the value or children
 * it was given, so the HTML the TypeScript service sends is unchanged.
 * `scripts/build-templates.ts` switches on build mode before importing the
 * templates; the helpers then emit `{{ expr }}`, `{% if %}` and `{% for %}` as
 * text, and the rendered markup becomes `email-rs/assets/templates/*.html.j2`.
 *
 * Rules for template authors (the golden tests enforce them):
 * - Every value that depends on props goes through `jv` (or is a prop the
 *   build script passes as a marker), and every prop-dependent branch or loop
 *   through `JIf`, `jif` or `JFor`. Anything else is frozen at build time.
 * - Expressions are plain names, dots, `not`, `and`, `or`, `==` and numbers:
 *   React escapes quotes and `<`/`>`, which would corrupt the Jinja syntax.
 * - The Rust renderer computes every derived value (first names, formatted
 *   numbers, labels) under the names used here.
 */
import { appName as brandAppName, resolveAppName } from "@reloop/email/brand";
import type * as React from "react";
import { Preview } from "react-email";

let building = false;

/** The resolved app name; `{{ app_name }}` in build mode. */
export let appName: string = brandAppName;

/** Switch to build mode. Only `scripts/build-templates.ts` calls this. */
export function enableJinjaBuild(): void {
	building = true;
	appName = "{{ app_name }}";
}

/** Render as if `APP_NAME` were `raw` (golden fixtures only). */
export function setAppNameForFixtures(raw: string | undefined): void {
	appName = resolveAppName(raw);
}

export function isJinjaBuild(): boolean {
	return building;
}

/** `value`, or `{{ expr }}` in build mode. */
export function jv<T>(expr: string, value: T): T {
	return (building ? `{{ ${expr} }}` : value) as T;
}

/** String-level branch: `when ? a : b`, or `{% if %}a{% else %}b{% endif %}`. */
export function jif(test: string, when: boolean, a: string, b = ""): string {
	if (!building) return when ? a : b;
	return b
		? `{% if ${test} %}${a}{% else %}${b}{% endif %}`
		: `{% if ${test} %}${a}{% endif %}`;
}

interface JIfProps {
	/** Jinja test, evaluated by the Rust renderer. */
	test: string;
	/** The same condition, evaluated in TypeScript. */
	when: boolean;
	children: React.ReactNode;
	otherwise?: React.ReactNode;
}

/** Element-level branch: `{when ? children : otherwise}`. */
export function JIf({
	test,
	when,
	children,
	otherwise = null,
}: JIfProps): React.ReactNode {
	if (!building) return when ? children : otherwise;
	return (
		<>
			{`{% if ${test} %}`}
			{children}
			{otherwise !== null && "{% else %}"}
			{otherwise}
			{"{% endif %}"}
		</>
	);
}

interface JForProps<T> {
	/** Jinja iterable, e.g. `groups` or `group.records`. */
	each: string;
	/** Loop variable name, e.g. `group`. */
	as: string;
	items: readonly T[];
	/**
	 * Set when the body depends on `index`/`total` (first/last styling). In
	 * build mode the body is then rendered once per position and selected with
	 * `loop.first`/`loop.last`; use `jv("loop.index|pad2", ...)` for numbers.
	 */
	positional?: boolean;
	children: (item: T, index: number, total: number) => React.ReactNode;
}

/** `{items.map(children)}`, or `{% for as in each %}...{% endfor %}`. */
export function JFor<T>({
	each,
	as,
	items,
	positional = false,
	children,
}: JForProps<T>): React.ReactNode {
	if (!building) return items.map((item, i) => children(item, i, items.length));
	const sample = items[0];
	if (sample === undefined) {
		throw new Error(`JFor "${each}": build props need at least one item`);
	}
	const body = positional ? (
		<>
			{"{% if loop.first and loop.last %}"}
			{children(sample, 0, 1)}
			{"{% elif loop.first %}"}
			{children(sample, 0, 2)}
			{"{% elif loop.last %}"}
			{children(sample, 1, 2)}
			{"{% else %}"}
			{children(sample, 1, 3)}
			{"{% endif %}"}
		</>
	) : (
		children(sample, 0, 1)
	);
	return (
		<>
			{`{% for ${as} in ${each} %}`}
			{body}
			{"{% endfor %}"}
		</>
	);
}

/** Marker text the build script swaps for the computed preview. */
export const PREVIEW_MARKER = "{{ preview }}";

/**
 * `<Preview>`. In build mode the text is `{{ preview }}`; react-email pads the
 * hidden preview to 200 characters, so the build script replaces the padding
 * with `{{ preview_padding }}`, which the Rust renderer computes.
 */
export function JPreview({
	children,
}: {
	children: React.ReactNode;
}): React.ReactNode {
	if (building) return <Preview>{PREVIEW_MARKER}</Preview>;
	return <Preview>{children as string | string[]}</Preview>;
}
