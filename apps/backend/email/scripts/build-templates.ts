/**
 * Compile the react-email templates to MiniJinja for the Rust email service.
 *
 *   bun scripts/build-templates.ts           write the templates and fixtures
 *   bun scripts/build-templates.ts --check   fail if anything committed is stale
 *   bun scripts/build-templates.ts --only=otp,invite   rebuild some (no cleanup)
 *
 * Outputs (both committed):
 * - `assets/templates/<name>.html.j2`: each template rendered once in
 *   build mode (see `components/jinja.tsx`), so props become `{{ ... }}` and
 *   branches/loops become `{% ... %}`.
 * - `tests/golden/<name>/<case>.{json,html}`: the props of every case
 *   in `template-cases.ts` and the HTML react-email renders for them. The Rust
 *   golden test renders the same props and must produce the same bytes.
 *
 * Both outputs drop React's `<!-- -->` text separators. They only exist for
 * hydration, are invisible in mail clients, and their placement depends on how
 * JSX splits text, which markers change.
 */

// Dates in the templates (export expiry) are formatted in UTC, like Rust does.
process.env.TZ = "UTC";

import {
	mkdirSync,
	readdirSync,
	readFileSync,
	unlinkSync,
	writeFileSync,
} from "node:fs";
import { join } from "node:path";
import React from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { renderWhiteSpace } from "react-email";
import {
	enableJinjaBuild,
	PREVIEW_MARKER,
	setAppNameForFixtures,
} from "../components/jinja";
import { render } from "../render";
import { templateCases } from "./template-cases";

const EMAIL_DIR = join(import.meta.dir, "..");
const RS_DIR = EMAIL_DIR;
const TEMPLATE_DIR = join(RS_DIR, "assets", "templates");
const GOLDEN_DIR = join(RS_DIR, "tests", "golden");

const m = (name: string): string => `{{ ${name} }}`;

/**
 * Props for the build render. Values the template prints as-is are markers;
 * the rest are samples that only keep the template code running (whatever
 * depends on them is marked with `jv`/`jif`/`JIf`/`JFor` in the TSX). Lists
 * need at least one item so `JFor` has a body to render.
 */
const buildProps: Record<string, Record<string, unknown>> = {
	"api-key-created": {
		fullName: "User",
		keyName: m("key_name"),
		keyPrefix: m("key_prefix"),
		createdAt: m("created_at"),
		ipAddress: m("ip_address"),
		location: m("location"),
		manageKeysUrl: m("manage_keys_url"),
		baseUrl: m("base_url"),
	},
	"dedicated-ip-assigned": {
		fullName: "User",
		organizationName: m("organization_name"),
		address: m("address"),
		hostname: m("hostname"),
		warmup: { day: 1, totalDays: 42, overflow: "shared" },
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	"dns-config": {
		fullName: "User",
		domain: m("domain"),
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	"domain-verified": {
		fullName: "User",
		domain: m("domain"),
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
		isSendingEmailEnabled: true,
		isReceivingEmailEnabled: true,
		isTrackingEnabled: true,
	},
	"export-ready": {
		totalRows: 1,
		fileName: m("file_name"),
		downloadUrl: m("download_url"),
		expiresAt: "",
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	invite: {
		inviteeName: m("invitee_name"),
		inviterName: m("inviter_name"),
		inviterEmail: m("inviter_email"),
		teamName: m("team_name"),
		inviteUrl: m("invite_url"),
		baseUrl: m("base_url"),
	},
	"org-joined": {
		memberName: "User",
		orgName: m("org_name"),
		role: m("role"),
		inviterName: m("inviter_name"),
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	otp: {
		otp: m("otp"),
		email: "user@example.com",
		baseUrl: m("base_url"),
	},
	"payment-failed": {
		fullName: "User",
		planName: m("plan_name"),
		amount: m("amount"),
		failureReason: m("failure_reason"),
		nextRetryDate: m("next_retry_date"),
		updateBillingUrl: m("update_billing_url"),
		baseUrl: m("base_url"),
	},
	"quota-warning": {
		fullName: "User",
		percentUsed: 80,
		emailsSent: 8000,
		emailsLimit: 10000,
		resetDate: m("reset_date"),
		upgradeUrl: m("upgrade_url"),
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	"organization-restricted": {
		fullName: "User",
		organizationName: m("organization_name"),
		message: m("message"),
		supportUrl: m("support_url"),
		baseUrl: m("base_url"),
	},
	"reputation-notice": {
		fullName: "User",
		organizationName: m("organization_name"),
		domain: m("domain"),
		level: 3,
		reason: "bounce_rate",
		sent: 1,
		bounced: 1,
		complaint: 1,
		bounceRate: 0.01,
		complaintRate: 0.01,
		bounceBlockRate: 0.05,
		complaintBlockRate: 0.003,
		pausedUntil: m("paused_until"),
		dashboardUrl: m("dashboard_url"),
		baseUrl: m("base_url"),
	},
	"signin-detected": {
		fullName: "User",
		email: m("email"),
		location: m("location"),
		time: m("time"),
		browser: m("browser"),
		device: m("device"),
		ipAddress: m("ip_address"),
		baseUrl: m("base_url"),
	},
	"startup-approved": {
		fullName: "User",
		company: m("company"),
		email: "user@example.com",
		baseUrl: m("base_url"),
	},
	"trial-ending": {
		fullName: "User",
		daysLeft: 3,
		trialEndDate: m("trial_end_date"),
		currentPlan: m("current_plan"),
		upgradeUrl: m("upgrade_url"),
		baseUrl: m("base_url"),
	},
	welcome: {
		fullName: "User",
		baseUrl: m("base_url"),
	},
};

const HEADER =
	"{#- Generated by apps/backend/email/scripts/build-templates.ts from emails/{name}.tsx. Do not edit. -#}\n";

type EmailComponent = (props: Record<string, unknown>) => React.ReactNode;

async function loadTemplate(name: string): Promise<EmailComponent> {
	const mod = (await import(join(EMAIL_DIR, "emails", `${name}.tsx`))) as {
		default: EmailComponent;
	};
	return mod.default;
}

function stripTextSeparators(html: string): string {
	return html.replaceAll("<!-- -->", "");
}

async function renderHtml(
	component: EmailComponent,
	props: Record<string, unknown>,
): Promise<string> {
	return stripTextSeparators(
		await render(React.createElement(component, props)),
	);
}

function count(haystack: string, needle: string): number {
	return haystack.split(needle).length - 1;
}

/** Turn the build-mode render into a MiniJinja template. */
function toJinja(name: string, html: string): string {
	// react-email pads the hidden preview to 200 characters based on the text
	// it saw, i.e. the marker. Rust computes the padding for the real text.
	const padding = renderToStaticMarkup(
		React.createElement(React.Fragment, null, renderWhiteSpace(PREVIEW_MARKER)),
	);
	if (count(html, padding) !== 1) {
		throw new Error(`${name}: expected one preview padding block`);
	}
	let out = html.replace(padding, "{{ preview_padding }}");

	// The hidden preview is left out of the plain-text part.
	const preview =
		/<div [^>]*data-skip-in-text="true">\{\{ preview \}\}\{\{ preview_padding \}\}<\/div>/g;
	const previews = out.match(preview) ?? [];
	if (previews.length !== 1) {
		throw new Error(`${name}: expected one hidden preview block`);
	}
	out = out.replace(
		preview,
		(div) => `{% if not plain_text %}${div}{% endif %}`,
	);

	// React escapes `&`, quotes and angle brackets; inside a tag that would
	// mean an expression used characters the marker rules forbid.
	for (const tag of out.match(/\{[{%#][\s\S]*?[}%#]\}/g) ?? []) {
		if (/[&<>"']/.test(tag)) {
			throw new Error(`${name}: escaped character in Jinja tag ${tag}`);
		}
	}
	return HEADER.replace("{name}", name) + out;
}

/** Every file this script owns, keyed by absolute path. */
async function buildOutputs(): Promise<Map<string, string>> {
	const outputs = new Map<string, string>();
	const names = Object.keys(templateCases)
		.filter((n) => !only || only.includes(n))
		.sort();

	// Golden fixtures first, in normal mode.
	for (const name of names) {
		const component = await loadTemplate(name);
		for (const c of templateCases[name] ?? []) {
			setAppNameForFixtures(c.appName);
			const html = await renderHtml(component, c.props);
			const dir = join(GOLDEN_DIR, name);
			const fixture = c.appName
				? { appName: c.appName, props: c.props }
				: { props: c.props };
			outputs.set(
				join(dir, `${c.name}.json`),
				`${JSON.stringify(fixture, null, "\t")}\n`,
			);
			outputs.set(join(dir, `${c.name}.html`), html);
		}
	}
	setAppNameForFixtures(process.env.APP_NAME);

	enableJinjaBuild();
	for (const name of names) {
		const props = buildProps[name];
		if (!props) throw new Error(`${name}: no build props`);
		const html = await renderHtml(await loadTemplate(name), props);
		outputs.set(join(TEMPLATE_DIR, `${name}.html.j2`), toJinja(name, html));
	}
	return outputs;
}

function listFiles(dir: string): string[] {
	try {
		return readdirSync(dir, { recursive: true, withFileTypes: true })
			.filter((e) => e.isFile())
			.map((e) => join(e.parentPath, e.name));
	} catch {
		return [];
	}
}

function readOrNull(path: string): string | null {
	try {
		return readFileSync(path, "utf8");
	} catch {
		return null;
	}
}

const emailDirs = new Set(Object.keys(templateCases));
const missing = Object.keys(buildProps).filter((n) => !emailDirs.has(n));
const onDisk = readdirSync(join(EMAIL_DIR, "emails"))
	.filter((f) => f.endsWith(".tsx"))
	.map((f) => f.slice(0, -4));
const uncovered = onDisk.filter((n) => !emailDirs.has(n) || !buildProps[n]);
if (missing.length || uncovered.length) {
	console.error(
		`templates without cases or build props: ${[...missing, ...uncovered].join(", ")}`,
	);
	process.exit(1);
}

const only = process.argv
	.find((a) => a.startsWith("--only="))
	?.slice("--only=".length)
	.split(",");
const outputs = await buildOutputs();
const owned = [...listFiles(TEMPLATE_DIR), ...listFiles(GOLDEN_DIR)];

if (process.argv.includes("--check")) {
	const stale = [...outputs].filter(([p, c]) => readOrNull(p) !== c);
	const extra = only ? [] : owned.filter((p) => !outputs.has(p));
	if (stale.length || extra.length) {
		for (const [p] of stale) console.error(`stale: ${p}`);
		for (const p of extra) console.error(`unexpected: ${p}`);
		console.error(
			"Run `bun scripts/build-templates.ts` in apps/backend/email and commit the result.",
		);
		process.exit(1);
	}
	console.log(`email templates are up to date (${outputs.size} files)`);
} else {
	for (const [p, c] of outputs) {
		mkdirSync(join(p, ".."), { recursive: true });
		if (readOrNull(p) !== c) writeFileSync(p, c);
	}
	for (const p of owned) {
		if (!only && !outputs.has(p)) {
			console.warn(`removing ${p}`);
			unlinkSync(p);
		}
	}
	console.log(`wrote ${outputs.size} files`);
}
