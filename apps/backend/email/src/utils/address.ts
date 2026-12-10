/**
 * Header-safe formatting for values that end up in RFC 5322 headers.
 *
 * Org names, inviter names and API key names are chosen by users. Put raw into
 * `From: ${orgName} via App <org@…>`, a name like `Bob <ceo@bank.com>` or one
 * containing CR/LF changes which address the From parses to, or injects new
 * headers. Everything user-controlled goes through these helpers first.
 */

/** Longest display name we emit; long enough for "<org> via <app>". */
export const MAX_DISPLAY_NAME_LENGTH = 120;

/** Longest subject we emit. Well under the 998-octet header line limit. */
export const MAX_SUBJECT_LENGTH = 250;

// C0/C1 controls (CR, LF, NUL, tab, …) plus Unicode line/paragraph separators,
// which some MUAs and parsers also treat as line breaks.
// biome-ignore lint/suspicious/noControlCharactersInRegex: matching control characters is the point.
const CONTROL_CHARS = /[\u0000-\u001f\u007f-\u009f\u2028\u2029]/g;

function truncate(value: string, max: number): string {
	// Array.from splits by code point, so truncation never leaves half a surrogate pair.
	const chars = Array.from(value);
	return chars.length > max ? `${chars.slice(0, max - 1).join("")}…` : value;
}

/** Replace control characters with spaces, collapse whitespace, trim and cap. */
export function sanitizeHeaderText(value: string, maxLength: number): string {
	const cleaned = String(value ?? "")
		.replace(CONTROL_CHARS, " ")
		.replace(/\s+/g, " ")
		.trim();
	return truncate(cleaned, maxLength);
}

/**
 * Clean a display name: no control characters, and none of the characters
 * that end or escape a quoted-string or open an address (`" \ < >`). We drop
 * them rather than backslash-escaping, because downstream parsers (the mail
 * API's regex-based From parsing) do not all honour RFC 5322 escapes.
 */
export function sanitizeDisplayName(name: string): string {
	return sanitizeHeaderText(
		String(name ?? "").replace(/["\\<>]/g, ""),
		MAX_DISPLAY_NAME_LENGTH,
	);
}

/**
 * Build `"Display Name" <local@domain>`. The name is always a quoted-string,
 * so `,`, `;`, `:`, `@` and `(` inside it are inert. Non-ASCII stays UTF-8
 * (RFC 6532); nodemailer's MailComposer, used both by the SMTP path and by the
 * mail API, RFC 2047-encodes it when it writes the header.
 */
export function formatFrom(displayName: string, address: string): string {
	const addr = address.trim();
	if (!/^[^\s"<>@,;:\\]+@[^\s"<>@,;:\\]+$/.test(addr)) {
		throw new Error("Invalid From address for system mail");
	}
	const name = sanitizeDisplayName(displayName);
	return name ? `"${name}" <${addr}>` : addr;
}

/** Sanitize a subject that may contain user-controlled text. */
export function sanitizeSubject(subject: string): string {
	return sanitizeHeaderText(subject, MAX_SUBJECT_LENGTH);
}
