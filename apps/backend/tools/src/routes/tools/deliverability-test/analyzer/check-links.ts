import { type PinnedTransport, requestPinned } from "@reloop/webhook-delivery";
import { isBlockedHostname } from "../../../../lib/ssrf";
import type { CategoryResult, CheckItem } from "../deliverability-test.types";
import type { ParsedEmailData } from "./parse-mime";

export interface LinksCheckResult {
	category: CategoryResult;
	totalLinks: number;
	brokenLinks: string[];
	shorteners: string[];
	insecureLinks: string[];
}

const SUSPICIOUS_SHORTENERS = [
	"bit.ly",
	"tinyurl.com",
	"t.co",
	"is.gd",
	"buff.ly",
	"ow.ly",
	"rb.gy",
	"cutt.ly",
];

interface ExtractedLink {
	url: string;
	displayText?: string;
	source: "html" | "text";
}

// Everything here runs on attacker-supplied mail, so extraction is bounded:
// at most this much of each part is scanned and this many links are kept.
const MAX_SCAN_CHARS = 512 * 1024;
const MAX_LINKS = 200;
const MAX_TAG_CHARS = 2048;
const MAX_ANCHOR_TEXT_CHARS = 2048;

/**
 * `<a ... href="...">text</a>` without a backtracking regex: the old
 * `<a\s+(?:[^>]*?\s+)?href=...(.*?)<\/a>` was polynomial on crafted HTML.
 * Each step below is bounded by a fixed window, so the scan is linear.
 */
function extractHtmlAnchors(
	html: string,
): Array<{ href: string; text: string }> {
	const source = html.slice(0, MAX_SCAN_CHARS);
	const lower = source.toLowerCase();
	const anchors: Array<{ href: string; text: string }> = [];
	let from = 0;
	// Next ">" and "</a>" at or after the cursor. Both only move forward, so
	// a page of unterminated "<a <a <a" can't make each step rescan the rest.
	let nextGt = -1;
	let nextClose = -2; // -2: not searched yet, -1: none left

	while (anchors.length < MAX_LINKS) {
		const start = lower.indexOf("<a", from);
		if (start === -1) break;
		from = start + 2;
		if (!/\s/.test(lower[start + 2] ?? "")) continue;

		if (nextGt < start) nextGt = lower.indexOf(">", start);
		if (nextGt === -1) break;
		const tagEnd = nextGt;
		if (tagEnd - start > MAX_TAG_CHARS) continue;
		const tag = source.slice(start, tagEnd);
		const href = /\shref\s*=\s*["']([^"']*)["']/i.exec(tag)?.[1]?.trim();
		from = tagEnd + 1;
		if (!href) continue;

		if (nextClose !== -1 && nextClose < tagEnd) {
			nextClose = lower.indexOf("</a>", tagEnd);
		}
		const inner =
			nextClose !== -1 && nextClose - tagEnd <= MAX_ANCHOR_TEXT_CHARS
				? source.slice(tagEnd + 1, nextClose)
				: "";
		// [^<>] stops at the next "<", so stray "<" can't cause rescans.
		anchors.push({ href, text: inner.replace(/<[^<>]*>/g, "").trim() });
	}

	return anchors;
}

function extractLinks(email: ParsedEmailData): ExtractedLink[] {
	const links: ExtractedLink[] = [];
	const seenUrls = new Set<string>();

	if (email.html) {
		for (const { href, text } of extractHtmlAnchors(email.html)) {
			if (href.startsWith("http://") || href.startsWith("https://")) {
				if (!seenUrls.has(href)) {
					seenUrls.add(href);
					links.push({ url: href, displayText: text, source: "html" });
				}
			}
		}
	}

	// Extract from plain text (a single character class: linear time).
	const textContent = `${email.text}\n${email.subject}`.slice(
		0,
		MAX_SCAN_CHARS,
	);
	const rawUrlRegex = /https?:\/\/[^\s"'<>]{1,2048}/gi;
	for (const match of textContent.matchAll(rawUrlRegex)) {
		if (links.length >= MAX_LINKS) break;
		const clean = match[0].replace(/[.,;:)]+$/, "");
		if (!seenUrls.has(clean)) {
			seenUrls.add(clean);
			links.push({ url: clean, source: "text" });
		}
	}

	return links;
}

export type ProbeResult = {
	status: number | null;
	ok: boolean;
	skipped?: boolean;
	error?: string;
};

/**
 * HEAD one link from the message, through the shared SSRF guard.
 *
 * Only `https://` on the default port is probed. The links come from
 * anonymous mail and the result is readable by the sender, so allowing
 * `http:` or any port turned this into a public port scanner. Other links
 * are skipped (not reported as broken); the insecure-link rule still flags
 * `http:`.
 */
export async function probeUrl(
	url: string,
	transport: PinnedTransport = requestPinned,
): Promise<ProbeResult> {
	let parsed: URL;
	try {
		parsed = new URL(url);
	} catch {
		return { status: null, ok: false, error: "Invalid URL" };
	}

	if (
		parsed.protocol !== "https:" ||
		(parsed.port !== "" && parsed.port !== "443") ||
		parsed.username ||
		parsed.password
	) {
		return { status: null, ok: true, skipped: true };
	}

	const hostname = parsed.hostname.replace(/^\[|\]$/g, "");
	if (isBlockedHostname(hostname)) {
		return { status: null, ok: false, error: "Blocked destination" };
	}

	try {
		const resp = await transport({
			url: parsed.toString(),
			method: "HEAD",
			allowHttp: false,
			timeoutMs: 1500,
			maxBytes: 64 * 1024,
			headers: {
				"User-Agent":
					"Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) Chrome/120.0.0.0 Safari/537.36",
			},
		});
		return {
			status: resp.status,
			ok: resp.status < 400,
		};
	} catch (e: unknown) {
		const err = e as { kind?: string };
		return {
			status: null,
			ok: false,
			error:
				err.kind === "ssrf"
					? "Blocked destination"
					: err.kind === "timeout"
						? "Timeout"
						: "Connection failed",
		};
	}
}

export async function checkLinks(
	email: ParsedEmailData,
	transport: PinnedTransport = requestPinned,
): Promise<LinksCheckResult> {
	const items: CheckItem[] = [];
	let totalDeduction = 0;

	const extracted = extractLinks(email);
	const totalLinks = extracted.length;

	const brokenLinks: string[] = [];
	const shorteners: string[] = [];
	const insecureLinks: string[] = [];
	const deceptiveLinks: Array<{ text: string; href: string }> = [];

	for (const link of extracted) {
		const lower = link.url.toLowerCase();

		// Insecure HTTP check
		if (lower.startsWith("http://")) {
			insecureLinks.push(link.url);
		}

		// Shorteners check
		for (const short of SUSPICIOUS_SHORTENERS) {
			if (lower.includes(short) && !shorteners.includes(short)) {
				shorteners.push(short);
			}
		}

		// Deceptive anchor text check (e.g. text says "https://paypal.com" but href is different domain)
		if (link.displayText && /^https?:\/\//i.test(link.displayText)) {
			try {
				const textUrl = new URL(link.displayText);
				const hrefUrl = new URL(link.url);
				if (textUrl.hostname.toLowerCase() !== hrefUrl.hostname.toLowerCase()) {
					deceptiveLinks.push({ text: link.displayText, href: link.url });
				}
			} catch {}
		}
	}

	// 1. Phishing / deceptive text mismatch
	if (deceptiveLinks.length > 0) {
		const penalty = -2.5;
		totalDeduction += penalty;
		items.push({
			id: "links-deceptive",
			title: "Mismatched link display URL (Phishing Indicator)",
			mark: penalty,
			status: "fail",
			description:
				"Link text displays a URL that points to a completely different domain.",
			details: deceptiveLinks.map(
				(d) => `• Display text: "${d.text}" points to "${d.href}"`,
			),
			recommendations: [
				"Ensure link text matches the actual destination URL or use non-URL descriptive anchor text (e.g. 'View Dashboard').",
			],
		});
	}

	// 2. URL Shorteners
	if (shorteners.length > 0) {
		const penalty = -Math.min(2.0, shorteners.length * 1.0);
		totalDeduction += penalty;
		items.push({
			id: "links-shortener",
			title: `Generic URL Shortener detected (${shorteners.join(", ")})`,
			mark: penalty,
			status: "fail",
			description:
				"Spam filters heavily penalize link shorteners because they hide the true destination.",
			details: shorteners.map((s) => `• Detected shortener domain: ${s}`),
			recommendations: [
				"Use direct branded domain links instead of generic URL shorteners.",
			],
		});
	}

	// 3. Insecure HTTP
	if (insecureLinks.length > 0) {
		const penalty = -0.5;
		totalDeduction += penalty;
		items.push({
			id: "links-http",
			title: `Insecure HTTP links (${insecureLinks.length} found)`,
			mark: penalty,
			status: "warn",
			description: `${insecureLinks.length} link(s) use unencrypted http:// instead of https://.`,
			details: insecureLinks.slice(0, 3).map((l) => `• ${l}`),
			recommendations: ["Update all links in your template to use HTTPS."],
		});
	}

	// 4. Reachability probe (up to 5 HTTPS links; see probeUrl for why only HTTPS)
	const sampleToProbe = extracted
		.filter((l) => l.url.toLowerCase().startsWith("https://"))
		.slice(0, 5);
	const probeResults = await Promise.all(
		sampleToProbe.map(async (l) => {
			const res = await probeUrl(l.url, transport);
			return { url: l.url, ...res };
		}),
	);

	for (const p of probeResults) {
		if (!p.ok) {
			brokenLinks.push(`${p.url} (${p.status ? `HTTP ${p.status}` : p.error})`);
		}
	}

	if (brokenLinks.length > 0) {
		const penalty = -Math.min(1.5, brokenLinks.length * 0.5);
		totalDeduction += penalty;
		items.push({
			id: "links-broken",
			title: `Unreachable or broken links (${brokenLinks.length})`,
			mark: penalty,
			status: "warn",
			description:
				"Some links in the email returned HTTP error codes or timed out during verification.",
			details: brokenLinks.map((b) => `• ${b}`),
			recommendations: [
				"Verify that all links in your campaign lead to live, accessible web pages.",
			],
		});
	}

	// Clean report item if all links healthy
	if (totalLinks > 0 && totalDeduction === 0) {
		items.push({
			id: "links-clean",
			title: `Links verified (${totalLinks} links found)`,
			mark: 0,
			status: "pass",
			description: `All ${totalLinks} extracted links use HTTPS, point to matching domains, and are reachable.`,
		});
	} else if (totalLinks === 0) {
		items.push({
			id: "links-none",
			title: "No links detected",
			mark: 0,
			status: "pass",
			description: "Message contains no external URLs.",
		});
	}

	const categoryStatus =
		totalDeduction <= -1.5 ? "fail" : totalDeduction < 0 ? "warn" : "pass";

	return {
		category: {
			id: "links",
			title: "Links & URLs",
			mark: Math.max(-4.0, totalDeduction),
			status: categoryStatus,
			items,
		},
		totalLinks,
		brokenLinks,
		shorteners,
		insecureLinks,
	};
}
