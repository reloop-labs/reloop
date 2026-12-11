// Captures what the TypeScript inbox tester (apps/backend/tools, mailparser)
// makes of a corpus of messages, for the Rust golden tests in `../tests.rs`.
//
//   bun apps/backend/tools-rs/src/routes/tools/deliverability_test/testdata/capture.ts
//   bunx biome check --write apps/backend/tools-rs/src/routes/tools/deliverability_test/testdata
//
// Writes corpus.json (name -> raw MIME), dns.json (the DNS answers both
// sides use) and goldens.json (name -> parse summary + analyzer output).
// DNS is faked by patching node:dns/promises, link probes by a transport
// stub keyed on the URL, so the capture is deterministic and offline.
// Bounds that need inputs over a megabyte (header block > 1 MB, 10 MB
// bodies) are tested in Rust only (`mime_bombs_are_bounded`).

import dns from "node:dns/promises";
import { writeFileSync } from "node:fs";
import { join } from "node:path";
import { checkBody } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-body";
import { checkDkim } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-dkim";
import { checkDmarc } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-dmarc";
import { checkLinks } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-links";
import { checkRdns } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-rdns";
import { checkRspamdAndContent } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-rspamd";
import { checkSpf } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/check-spf";
import { parseMime } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/parse-mime";
import { computeDeliverabilityScore } from "../../../../../../tools/src/routes/tools/deliverability-test/analyzer/score";
import type { CategoryResult } from "../../../../../../tools/src/routes/tools/deliverability-test/deliverability-test.types";

const crlf = (...lines: string[]): string => lines.join("\r\n");
const lf = (...lines: string[]): string => lines.join("\n");
const b64 = (s: string): string =>
	(
		Buffer.from(s)
			.toString("base64")
			.match(/.{1,76}/g) ?? []
	).join("\r\n");

const tinyPng =
	"iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mNkYPhfDwAChwGA60e6kgAAAABJRU5ErkJggg==";

const nested = (depth: number): string => {
	let body = crlf("Content-Type: text/plain", "", "deep leaf");
	for (let i = depth; i > 0; i--) {
		body = crlf(
			`Content-Type: multipart/mixed; boundary="n${i}"`,
			"",
			`--n${i}`,
			body,
			`--n${i}--`,
		);
	}
	return crlf("From: deep@example.com", "Subject: Deep", body);
};

const manyParts = (count: number): string => {
	const parts: string[] = [];
	for (let i = 0; i < count; i++) {
		parts.push("--many", "Content-Type: text/plain", "", `part ${i}`);
	}
	return crlf(
		"From: many@example.com",
		"Subject: Many parts",
		'Content-Type: multipart/mixed; boundary="many"',
		"",
		...parts,
		"--many--",
	);
};

const corpus: Record<string, string> = {
	alternative: crlf(
		'From: "Reloop Notifications" <support@reloop.sh>',
		'To: "Test User" <test-a1b2c3@mail-test.reloop.email>',
		"Subject: Welcome to Reloop!",
		"Date: Mon, 25 Aug 2026 10:00:00 +0000",
		"Message-ID: <test-12345@reloop.sh>",
		"Return-Path: <bounces@reloop.sh>",
		"Received: from mail.reloop.sh (mail.reloop.sh [93.184.216.34]) by inbound.reloop.sh; Mon, 25 Aug 2026 10:00:01 +0000",
		"DKIM-Signature: v=1; a=rsa-sha256; d=reloop.sh; s=reloop; c=relaxed/relaxed; q=dns/txt; bh=abc12345=; b=xyz9876=",
		"Authentication-Results: mx.reloop.sh; dkim=pass (signature verified); spf=pass (reloop.sh: 93.184.216.34)",
		"X-Spam-Score: -1.2",
		"X-Spam-Status: No, score=-1.2 required=5 tests=R_SPF_ALLOW,R_DKIM_ALLOW,MIME_GOOD",
		"List-Unsubscribe: <https://reloop.sh/u/1>, <mailto:u@reloop.sh>",
		"List-Unsubscribe-Post: List-Unsubscribe=One-Click",
		'Content-Type: multipart/alternative; boundary="boundary-123"',
		"",
		"--boundary-123",
		'Content-Type: text/plain; charset="utf-8"',
		"",
		"Welcome to Reloop. We're excited to have you on board.",
		"Visit your dashboard at https://reloop.sh/dashboard.",
		"",
		"--boundary-123",
		'Content-Type: text/html; charset="utf-8"',
		"",
		"<!DOCTYPE html>",
		"<html>",
		"<body>",
		"  <h1>Welcome to Reloop</h1>",
		"  <p>We're excited to have you on board.</p>",
		'  <p><a href="https://reloop.sh/dashboard">Go to Dashboard</a></p>',
		'  <img src="https://reloop.sh/logo.png" alt="Reloop Logo" />',
		"</body>",
		"</html>",
		"--boundary-123--",
	),
	html_root: crlf(
		"From: Sender <news@shop.example>",
		"To: buyer@example.net",
		"Subject: FREE MONEY!!! Act now",
		"Received: from smtp.shop.example (smtp.shop.example [2606:2800:220:1:248:1893:25c8:1946]) by mx",
		"X-Spam-Score: 7.25",
		"X-Spam-Action: reject",
		"X-Spam-Status: Yes, score=7.25 tests=SUBJ_ALL_CAPS,BAYES_SPAM,R_SPF_FAIL,R_DKIM_REJECT,SUBJECT_ENDS_EXCLAIM",
		"Content-Type: text/html; charset=utf-8",
		"",
		'<html><head><style>p{color:red}</style><title>Deals &amp; more</title></head><body><h1>Big Sale Today</h1><h2>Limited time</h2><p>Hello <a href="https://bit.ly/3xyz">click here</a> and <a href="https://evil.example/login">https://paypal.com/security</a> or <a href="http://insecure.example/x">plain</a>.</p><img src="https://cdn.example/a.png"><img src="https://cdn.example/b.png" alt="B"><ul><li>One</li><li>Two <ul><li>nested</li></ul></li></ul><ol start="3" type="i"><li>three</li><li>four</li></ol><script>var a = 1;</script><table><tr><td>A</td><td>B</td></tr><tr><th>C</th></tr></table><form action="x"><input name=q></form>&amp; &nbsp;x &copy; &rsquo; &#169; &#x263A; &bogus; &amp<br>line<br/>two<hr><blockquote><p>quoted text</p></blockquote><pre>  keep   spaces\n  here</pre><p>A very long paragraph that should be wrapped by html-to-text because it is far longer than eighty characters in total length.</p><p>Supercalifragilisticexpialidocious-and-a-very-long-unbreakable-token-that-exceeds-eighty-characters-easily-yes</p><a href="mailto:hi@shop.example">Email us</a> <a href="#top">Top</a> <a href="https://same.example/">https://same.example/</a><a href="https://noText.example/"></a><div>Free gift card - winner! Click here, act now, 100% free, no cost, risk free.</div><wbr><iframe src="https://x"></iframe></body></html>',
	),
	text_only: lf(
		"From: alice@example.org",
		"To: Bob <bob@example.com>",
		"Subject: Lunch?",
		"Message-ID: no-brackets@example.org",
		"",
		"Hi Bob,",
		"Lunch at noon? See https://maps.example.com/place?id=1, or (https://tinyurl.com/abc).",
		"http://old.example/path;",
		"Cheers",
	),
	mixed_attachment: crlf(
		"From: =?UTF-8?B?w4lsb2RpZQ==?= <elodie@example.fr>",
		"To: =?utf-8?q?Caf=C3=A9?= <cafe@example.com>, other@example.com",
		"To: second-to@example.com",
		"Subject: =?utf-8?q?R=C3=A9sum=C3=A9_attached?= =?utf-8?q?_please_review?=",
		"Subject: Second subject wins",
		"Return-Path: bounce@bounce.example.fr",
		'Content-Type: multipart/mixed; boundary="outer"',
		"",
		"This is a preamble.",
		"--outer",
		'Content-Type: multipart/alternative; boundary="inner"',
		"",
		"--inner",
		"Content-Type: text/plain; charset=iso-8859-1",
		"Content-Transfer-Encoding: quoted-printable",
		"",
		"Bonjour, voici mon r=E9sum=E9.=",
		" Merci =3D thanks.",
		"--inner",
		"Content-Type: text/html; charset=windows-1252",
		"Content-Transfer-Encoding: quoted-printable",
		"",
		"<p>Bonjour, voici mon r=E9sum=E9 =80 =93 dash.</p>",
		"--inner--",
		"--outer",
		'Content-Type: application/pdf; name="cv.pdf"',
		'Content-Disposition: attachment; filename="cv.pdf"',
		"Content-Transfer-Encoding: base64",
		"",
		b64("%PDF-1.4 fake pdf body"),
		"--outer",
		"Content-Type: text/calendar; charset=utf-8",
		"",
		"BEGIN:VCALENDAR",
		"--outer--",
		"epilogue",
	),
	related_cid: crlf(
		"From: Newsletter <news@letters.example>",
		"To: reader@example.com",
		"Subject: Monthly news with a logo",
		'Content-Type: multipart/alternative; boundary="alt"',
		"",
		"--alt",
		"Content-Type: text/plain",
		"",
		"Plain version",
		"--alt",
		'Content-Type: multipart/related; boundary="rel"',
		"",
		"--rel",
		"Content-Type: text/html",
		"",
		'<html><body><p>Logo: <img src="cid:logo@x" alt="logo"> and <img src=\'cid:missing@x\'></p></body></html>',
		"--rel",
		"Content-Type: image/png",
		"Content-ID: <logo@x>",
		"Content-Transfer-Encoding: base64",
		"Content-Disposition: inline",
		"",
		tinyPng,
		"--rel--",
		"--alt--",
	),
	mixed_text_and_html: crlf(
		"From: mixed@example.com",
		"Subject: Mixed siblings",
		'Content-Type: multipart/mixed; boundary="m"',
		"",
		"--m",
		"Content-Type: text/plain",
		"",
		'Plain part with a link https://example.com/a?b=1&c="2" and <tags> & stuff.',
		"",
		"",
		"Second paragraph.   ",
		"--m",
		"Content-Type: text/html",
		"",
		"<div><b>Bold</b> html part</div>",
		"--m--",
	),
	encoded_words: crlf(
		'From: "Smith, John" <john@example.com>',
		"To: undisclosed-recipients:;",
		"Subject: =?ISO-8859-1?B?SWYgeW91IGNhbiByZWFkIHRoaXMgeW8=?=",
		" =?ISO-8859-2?B?dSB1bmRlcnN0YW5kIHRoZSBleGFtcGxlLg==?=",
		"X-Raw-UTF8: Café ünïcödé",
		"X-Empty:",
		"X-Empty: now set",
		"Constructor: ignored by the TS record",
		"123: numeric key",
		"Content-Type: text/plain; charset=koi8-r",
		"Content-Transfer-Encoding: base64",
		"",
		"8NLJ18XU!@#$ IMHU0NLJ18XU\r\nIQ==",
	),
	malformed: lf(
		"From Mailer-Daemon Mon Aug 25 10:00:00 2026",
		" leading continuation",
		"From: <broken@@example.com>",
		"no colon header line",
		": empty key",
		"To:",
		"Subject:",
		"Content-Type: multipart/mixed",
		"",
		"--nobody",
		"Content-Type: text/plain",
		"",
		"body without a boundary param",
	),
	unclosed_boundary: crlf(
		"From: Unclosed <u@unclosed.example>",
		"Subject: Unclosed",
		"Content-Type: multipart/alternative; boundary=b1",
		"",
		"--b1",
		"Content-Type: text/plain; format=flowed; delsp=yes",
		"",
		"This is a flowed ",
		"line that contin",
		" ues.",
		"> quoted",
		"",
		"--b1",
		"Content-Type: text/html",
		"Content-Transfer-Encoding: base64",
		"",
		"PGI+SGk8L2I+ PGk+dGhlcmU8L2k+",
		"QQ==QUJD",
		"RA",
	),
	no_blank_line:
		"From: a@b.example\r\nSubject: headers only\r\nX-Spam-Score: abc",
	bare_cr: "From: cr@example.com\rSubject: cr only\r\rBody",
	huge_headers: crlf(
		"From: big@big.example",
		`Subject: ${"S".repeat(120)}`,
		...Array.from(
			{ length: 400 },
			(_, i) =>
				`Received: from h${i}.example (h${i}.example [10.0.${i % 250}.1]) by x`,
		),
		`X-Long: ${"x".repeat(20_000)}`,
		"Content-Type: text/plain",
		"",
		"big headers",
	),
	deep_nesting: nested(60),
	too_many_parts: manyParts(1005),
	received_variants: crlf(
		"From: v@variants.example",
		"Subject: Received variants",
		"Received: from localhost (localhost [127.0.0.1]) by a",
		"Received: from [IPv6:2001:db8::1] by b",
		"Received: from relay.example (relay.example 192.168.1.10) by c",
		"Received: from 1.2.3.4567 and .5.6.7.8 and 9.10.11.12. ok",
		"Return-Path: <>",
		"",
		"body",
	),
	received_localhost_only: crlf(
		"From: l@loc.example",
		"Received: from localhost.localdomain (localhost [127.0.0.1])",
		"Received-SPF: softfail (domain of transitioning l@loc.example)",
		"",
		"x",
	),
	received_public_v4: crlf(
		"From: Public Sender <p@pub.example>",
		"Return-Path: <b@bounce.pub.example>",
		"Received: from mx.pub.example (mx.pub.example [93.184.216.34])",
		"\tby inbound.reloop.sh with ESMTPS; Mon, 25 Aug 2026",
		"DKIM-Signature: v=1; a=rsa-sha256; d=pub.example; s=sel1; bh=x; b=y",
		"Authentication-Results: mx; spf=fail smtp.mailfrom=bounce.pub.example",
		"Subject: Public v4",
		"",
		"Hello",
	),
	dkim_variants: crlf(
		"From: d@sub.dk.example",
		"DKIM-Signature: v=1; a=ed25519-sha256; d=dk.example; bh=x; b=y",
		"DKIM-Signature: v=1; d=other.example; s=s2",
		"Received: from x (x [8.8.8.8])",
		"Subject: DKIM variants",
		"",
		"x",
	),
	dkim_missing_key: crlf(
		"From: nokey@nokey.example",
		"DKIM-Signature: v=1; d=nokey.example; s=gone; bh=x; b=y",
		"Received-SPF: pass",
		"Subject: missing key",
		"",
		"x",
	),
	dkim_rspamd_fail: crlf(
		"From: rf@reject.example",
		"DKIM-Signature: v=1; d=reject.example; s=k1; bh=x; b=y",
		"X-Spam-Score: 0.01",
		"X-Spam-Status: No, tests=R_DKIM_REJECT",
		"Subject: rspamd says dkim failed",
		"",
		"x",
	),
	authres_only: crlf(
		"From: <ar@ar.example>",
		"Authentication-Results: mx; dkim=pass header.d=ar.example; spf=neutral",
		"Subject: authentication results only",
		"",
		"x",
	),
	multiple_spf: crlf(
		"From: m@multi.example",
		"Subject: two spf records",
		"",
		"x",
	),
	no_from: crlf("To: someone@example.com", "Subject: ", "", "no from"),
	rfc822_inline: crlf(
		"From: fwd@example.com",
		"Subject: Fwd: original",
		'Content-Type: multipart/mixed; boundary="f"',
		"",
		"--f",
		"Content-Type: text/plain",
		"",
		"See below.",
		"--f",
		"Content-Type: message/rfc822",
		"Content-Disposition: inline",
		"",
		"From: Original <orig@example.com>",
		"To: fwd@example.com",
		"Subject: original",
		"Date: Tue, 26 Aug 2026 09:30:00 +0200",
		"Content-Type: text/plain",
		"",
		"Original body https://orig.example/x",
		"--f",
		"Content-Type: message/rfc822",
		"",
		"From: attached@example.com",
		"Subject: attached message",
		"",
		"attached body",
		"--f--",
	),
	delivery_status: crlf(
		"From: MAILER-DAEMON@mx.example",
		"Subject: Undelivered",
		'Content-Type: multipart/report; report-type=delivery-status; boundary="r"',
		"",
		"--r",
		"Content-Type: text/plain",
		"",
		"Delivery failed.",
		"--r",
		"Content-Type: message/delivery-status",
		"",
		"Reporting-MTA: dns; mx.example",
		"Final-Recipient: rfc822; x@example.com",
		"--r--",
	),
	charsets: crlf(
		"From: c@charsets.example",
		"Subject: =?windows-1251?Q?=CF=F0=E8=E2=E5=F2?= and =?unknown-x?Q?abc?=",
		'Content-Type: multipart/mixed; boundary="c"',
		"",
		"--c",
		"Content-Type: text/plain; charset=utf-16le",
		"Content-Transfer-Encoding: base64",
		"",
		Buffer.from("Hi é", "utf16le").toString("base64"),
		"--c",
		"Content-Type: text/plain; charset=x-unknown-charset",
		"",
		"Café raw",
		"--c",
		"Content-Type: text/plain; charset=us-ascii",
		"Content-Transfer-Encoding: 8bit",
		"",
		"ascii ü",
		"--c--",
	),
	long_lines_html: crlf(
		"From: l@long.example",
		"Subject: x",
		"Content-Type: text/html",
		"",
		`<p>${"word ".repeat(60)}</p><p>${"<span>a</span>".repeat(5)}</p><p>${Array.from({ length: 12 }, (_, i) => `<a href="https://h${i}.example:${i % 3 ? 443 : 8080}/p">link ${i}</a>`).join(" ")}</p><p>${"y".repeat(2500)}</p>`,
	),
	ratio_html: crlf(
		"From: r@ratio.example",
		"Subject: Low ratio",
		'Content-Type: multipart/alternative; boundary="z"',
		"",
		"--z",
		"Content-Type: text/plain",
		"",
		"tiny",
		"--z",
		"Content-Type: text/html",
		"",
		`<table style="${"padding:0;".repeat(300)}"><tr><td>tiny</td></tr></table><object data="x"></object>`,
		"--z--",
	),
	links_probe: crlf(
		"From: lp@probe.example",
		"Subject: Probe me",
		"Content-Type: text/html",
		"",
		'<a href="https://broken.example/404">a</a><a href="https://timeout.example/">b</a><a href="https://refused.example/">c</a><a href="https://ok.example/">d</a><a href="https://blocked.example/">e</a><a href="https://sixth.example/">f</a><a href="https://127.0.0.1/">g</a><a href="https://user:pw@creds.example/">h</a><a href="https://t.co/x">i</a><a href="https://microsoft.com/">j</a>',
	),
	inline_image_no_cid: crlf(
		"From: img@example.com",
		"Subject: Picture",
		'Content-Type: multipart/mixed; boundary="i"',
		"",
		"--i",
		"Content-Type: text/plain",
		"",
		"see picture",
		"--i",
		"Content-Type: image/jpeg",
		"Content-Disposition: inline",
		"Content-Transfer-Encoding: base64",
		"",
		"/9j/4AAQSkZJRg==",
		"--i",
		'Content-Disposition: attachment; filename="notes.txt"',
		"",
		"attachment text",
		"--i",
		'Content-Type: application/octet-stream; name="pic.png"',
		"Content-ID: <pic>",
		"",
		"rawbytes",
		"--i--",
	),
	empty_parts: crlf(
		"From: e@empty.example",
		"Subject: Empty parts",
		'Content-Type: multipart/alternative; boundary="e"',
		"",
		"--e",
		"--e",
		"Content-Type: text/html",
		"",
		"",
		"--e",
		"Content-Type: text/plain",
		"",
		"   ",
		"--e--",
	),
	html_edge_cases: crlf(
		"From: Edge <edge@edge.example>",
		"Subject: =?UTF-8?Q?Emoji_=F0=9F=98=80?= and =?ISO-8859-1?Q?caf=E9?=",
		"Content-Type: TEXT/HTML; CHARSET=UTF-8 (comment)",
		"Content-Transfer-Encoding: Quoted-Printable",
		"",
		"<HTML><HEAD><TITLE>T&amp;itle</TITLE><!-- comment --></HEAD><BODY BGCOLOR=3Dwhite>",
		'<P>First<P>Second</p></p><DIV>Div <A HREF=3Dhttps://unquoted.example/x?a=3D1&amp;b=3D2>unquoted</A> <a>no href</a> <a href=3D"">empty</a></DIV>',
		"<br/><BR></br><table><tr><td><p>cell p</p></td><td>cell2</td></tr></table><![CDATA[cdata text]]>",
		"<blockquote>outer<blockquote>inner</blockquote></blockquote>",
		'<ol type=3D"a"><li>a<ol type=3D"I" start=3D"4"><li>four</li><li>five</li></ol></li><li>b</li></ol>',
		"<pre>pre <b>bold</b>\n  indented</pre>",
		"<p>a&nbsp;b&#x20;c &lt;tag&gt; &quot;q&quot; &AMP; &ampx; &#;</p>",
		'<p>Visit <a href=3D"https://a-very-long-domain-name-for-wrapping.example/with/a/really/long/path/that/keeps/going/on">this very long anchor text that goes on and on</a> now.</p>',
		"<p>wordundefinedword",
		`</p><p>${"z".repeat(70)}undefined${"q".repeat(30)}</p>`,
		'<img><img alt=3D"only alt"><svg><path/><text>svg text</text></svg><p>after svg</p>',
		"</BODY></HTML>",
	),
	no_body_html: crlf(
		"From: nb@nobody.example",
		"Subject: No body element",
		"Content-Type: text/html",
		"",
		"<head><title>Title only</title><style>.x{}</style></head><h3>Heading</h3>Loose text <b>bold</b><ul><li>one<li>two</ul><hr>end",
	),
	mixed_linkify: crlf(
		"From: lk@linkify.example",
		"Subject: Linkify",
		'Content-Type: multipart/mixed; boundary="lk"',
		"",
		"--lk",
		"Content-Type: text/plain; charset=utf-8",
		"",
		"Visit https://example.com/path. Or (https://paren.example/x) and https://q.example/a?b=c&d=e,",
		"Café ünïcode “quotes” — dash",
		"--lk",
		"Content-Type: text/html",
		"",
		"<p>Html sibling</p>",
		"--lk--",
	),
	headers_edge: crlf(
		"From: =?UTF-8?B?IlNtaXRoLCBKb2huIiA8am9obkBlbmMuZXhhbXBsZT4=?=",
		'To: Group Name: a@g.example, "B" <b@g.example>;, after@g.example',
		"To: =?utf-8?Q?=3Cevil=40x=2Eexample=3E?= <real@ok.example>",
		"Subject: =?utf-8?B?SGVsbG8g?=",
		" =?utf-8?B?d29ybGQ=?= =?iso-8859-1?q?_caf=E9?= tail",
		"Message-ID: <id-1@x>",
		"Message-ID:",
		"Received: from relay (relay [IPv6:2001:DB8::25]) by mx",
		"Return-Path: plain@return.example",
		"X-Spam-Score:   5.25 (spam)",
		"X-Spam-Status: Yes, tests= tests=SUBJ_ALL_CAPS,,MIME_GOOD",
		"X-Spam-Action: rewrite subject",
		'Content-Type: multipart/mixed; boundary="=_weird +(boundary)"',
		"",
		"--=_weird +(boundary) ",
		"Content-Type: text/plain",
		"",
		"not a boundary above (trailing space), so this is preamble",
		"--=_weird +(boundary)",
		"",
		"part without headers defaults to text/plain",
		"--=_weird +(boundary)",
		"Content-Type: application/octet-stream",
		"Content-Disposition: attachment; filename*=UTF-8''r%C3%A9sum%C3%A9.pdf",
		"Content-Transfer-Encoding: BASE64",
		"",
		"JVBERi0x",
		"--=_weird +(boundary)--",
	),
	raw_8bit:
		"From: r@raw.example\nSubject: Café raw subject\nContent-Type: text/plain\n\nRaw UTF-8 body: café ☃\n",
	japanese: crlf(
		"From: jp@jp.example",
		"Subject: =?ISO-2022-JP?B?GyRCJDMkcyRLJEEkTxsoQg==?=",
		"Content-Type: text/plain; charset=ISO-2022-JP",
		"Content-Transfer-Encoding: 7bit",
		"",
		"\u001b$B$3$s$K$A$O\u001b(B",
	),
	rfc822_inline_html: crlf(
		"From: fwd2@example.com",
		"Subject: Fwd with html",
		'Content-Type: multipart/mixed; boundary="g"',
		"",
		"--g",
		"Content-Type: text/html",
		"",
		"<p>See below</p>",
		"--g",
		"Content-Type: message/rfc822",
		"Content-Disposition: inline",
		"",
		'From: "O & Co" <o@example.com>',
		"To: a@example.com, b@example.com",
		"Cc: c@example.com",
		"Subject: =?utf-8?q?inner_=C3=A9?=",
		"Date: Thu, 27 Aug 2026 23:15:00 -0700",
		'Content-Type: multipart/alternative; boundary="h"',
		"",
		"--h",
		"Content-Type: text/plain",
		"",
		"inner text",
		"--h",
		"Content-Type: text/html",
		"",
		"<b>inner html</b>",
		"--h--",
		"--g--",
	),
	lf_mixed_endings:
		"From: m@mixed.example\r\nSubject: mixed endings\nContent-Type: multipart/alternative; boundary=x\r\n\r\n--x\nContent-Type: text/plain\r\n\nline one\r\nline two\n--x\r\nContent-Type: text/html\n\r\n<p>html</p>\r\n--x--\n",
	spf_variants: crlf(
		"From: s@spfvar.example",
		"Return-Path: <b@spfvar.example>",
		"Authentication-Results: mx; spf=neutral; dkim=fail",
		"DKIM-Signature: v=1; d=spfvar.example; s=k",
		"Received: from [93.184.216.34] by mx",
		"Subject: SPF neutral",
		"",
		"x",
	),
	linkify_fuzzy: crlf(
		"From: fz@fuzzy.example",
		"Subject: Fuzzy links",
		'Content-Type: multipart/mixed; boundary="fz"',
		"",
		"--fz",
		"Content-Type: text/plain",
		"",
		"Write to me@fuzzy.example or visit www.fuzzy.example and fuzzy.example/page, @handle",
		"--fz",
		"Content-Type: text/html",
		"",
		"<p>sibling</p>",
		"--fz--",
	),
	astral_wrap: crlf(
		"From: a@astral.example",
		`Subject: ${"\u{1F600}".repeat(40)}`,
		"X-Spam-Score: Infinity",
		"Content-Type: text/html; charset=utf-8",
		"",
		`<h1><a href="https://astral.example/">${"\u{1F600}".repeat(50)} link</a></h1><p>${"\u{1F680}word ".repeat(30)}</p><table><tr><td>a</td></tr><tr><td><table><tr><td>nested</td></tr></table></td></tr></table>`,
	),
	spammy_text: crlf(
		"From: spam@spammy.example",
		"Subject: URGENT WINNER CLAIM YOUR PRIZE NOW GUARANTEED",
		"X-Spam-Score: 3.3",
		"X-Spam-Status: Yes, score=3.3 tests=BAYES_SPAM,HFILTER_HELO_BAREIP",
		"Content-Type: text/plain",
		"",
		"CONGRATULATIONS!!! YOU ARE A WINNER. Act now, limited time, 100% free, no credit check, cash bonus, buy now, click here, order now, risk-free, earn money fast.",
	),
};

type Fixture = string[][] | string[] | string;
const fixtures: {
	txt: Record<string, Fixture>;
	ptr: Record<string, Fixture>;
	a: Record<string, Fixture>;
	aaaa: Record<string, Fixture>;
} = {
	txt: {
		"reloop.sh": [["v=spf1 include:_spf.reloop.sh ~all"], ["google-site=x"]],
		"reloop._domainkey.reloop.sh": [["v=DKIM1; k=rsa; ", "p=MIGfMA0"]],
		"_dmarc.reloop.sh": [["v=DMARC1; p=reject; rua=mailto:d@reloop.sh"]],
		"shop.example": [["v=spf1 +all"]],
		"_dmarc.shop.example": "ENOTFOUND",
		"example.org": "ENODATA",
		"_dmarc.example.org": [["v=DMARC1; p=quarantine"]],
		"bounce.example.fr": [["v=spf1 -all"]],
		"_dmarc.example.fr": [["v=DMARC1;p=none"]],
		"letters.example": "ESERVFAIL",
		"bounce.pub.example": [["v=spf1 ip4:93.184.216.34 -all"]],
		"sel1._domainkey.pub.example": [["v=DKIM1; p=abc"]],
		"_dmarc.pub.example": [["v=DMARC1; p=quarantine; adkim=s"]],
		"dk.example": "DEADLINE",
		"sub.dk.example": [["v=spf1 ~all"]],
		"_dmarc.sub.dk.example": "ENOTFOUND",
		"_dmarc.dk.example": [["v=DMARC1; p=none"]],
		"gone._domainkey.nokey.example": "ENOTFOUND",
		"nokey.example": [["v=spf1 ?all"]],
		"_dmarc.nokey.example": [["v=DMARC1; p=reject"]],
		"k1._domainkey.reject.example": [[""]],
		"reject.example": [["v=spf1 mx -all"]],
		"ar.example": [["v=spf1 -all"]],
		"_dmarc.ar.example": [["v=DMARC1; p=none; sp=reject"]],
		"multi.example": [["v=spf1 -all"], ["v=spf1 ~all"]],
		"loc.example": [["v=spf1 a -all"]],
		"spfvar.example": [["v=spf1 ?all"]],
		"k._domainkey.spfvar.example": [["v=DKIM1; p=x"]],
		"_dmarc.spfvar.example": [["v=DMARC1; p=reject"]],
		"edge.example": "ETIMEOUT",
		"_dmarc.loc.example": [["V=DMARC1; p=none"]],
	},
	ptr: {
		"93.184.216.34": ["mx.pub.example", "other.example"],
		"8.8.8.8": ["dns.google"],
		"2606:2800:220:1:248:1893:25c8:1946": "ENOTFOUND",
		"9.10.11.12": "ESERVFAIL",
	},
	a: {
		"mx.pub.example": ["93.184.216.34"],
		"dns.google": ["8.8.4.4"],
	},
	aaaa: {},
};

const fail = (code: string): never => {
	if (code === "DEADLINE")
		throw new Error("lookup did not respond within 2000ms");
	throw Object.assign(new Error(code), { code });
};
const answer = (table: Record<string, Fixture>, key: string): Fixture => {
	const value = table[key];
	if (value === undefined) return fail("ENOTFOUND");
	if (typeof value === "string") return fail(value);
	return value;
};
const fakeDns = dns as unknown as Record<string, unknown>;
fakeDns.resolveTxt = async (name: string) => answer(fixtures.txt, name);
fakeDns.reverse = async (ip: string) => answer(fixtures.ptr, ip);
fakeDns.resolve4 = async (name: string) => answer(fixtures.a, name);
fakeDns.resolve6 = async (name: string) => answer(fixtures.aaaa, name);

type Transport = Parameters<typeof checkLinks>[1];
const transport: Transport = async (input) => {
	const url = input.url;
	if (url.includes("broken.")) return okResult(404);
	if (url.includes("timeout."))
		throw Object.assign(new Error("t"), { kind: "timeout" });
	if (url.includes("refused."))
		throw Object.assign(new Error("ECONNREFUSED"), { kind: "network" });
	if (url.includes("blocked."))
		throw Object.assign(new Error("private"), { kind: "ssrf" });
	return okResult(url.includes("h1.") ? 302 : 200);
};
function okResult(status: number) {
	return {
		status,
		headers: {},
		body: "",
		bodyBuffer: Buffer.alloc(0),
		durationMs: 1,
		resolved: {
			hostname: "x",
			pinnedIp: "1.1.1.1",
			allIps: ["1.1.1.1"],
			family: 4 as const,
		},
	};
}

const blacklists: CategoryResult = {
	id: "blacklists",
	title: "Blacklists / DNSBL",
	mark: -0.5,
	status: "pass",
	items: [],
};

const goldens: Record<string, unknown> = {};
for (const [name, raw] of Object.entries(corpus)) {
	try {
		const email = await parseMime(raw);
		const [spf, dkim, rdns] = await Promise.all([
			checkSpf(email),
			checkDkim(email),
			checkRdns(email),
		]);
		const dmarc = await checkDmarc(email, spf, dkim);
		const signatureItems = [
			spf.item,
			dkim.item,
			dmarc.item,
			rdns.rdnsItem,
			rdns.heloItem,
		];
		const signatureMark = signatureItems.reduce(
			(sum, item) => sum + (item.mark || 0),
			0,
		);
		const signature: CategoryResult = {
			id: "signature",
			title: "Authentication & Identity",
			mark: Math.max(-6.0, Number.parseFloat(signatureMark.toFixed(1))),
			status: signatureItems.some((i) => i.status === "fail")
				? "fail"
				: signatureItems.some((i) => i.status === "warn")
					? "warn"
					: "pass",
			items: signatureItems,
		};
		const body = checkBody(email);
		const content = await checkRspamdAndContent(email);
		const links = await checkLinks(email, transport);
		const report = computeDeliverabilityScore({
			email,
			signatureCategory: signature,
			blacklistsCategory: blacklists,
			contentCategory: content.category,
			bodyCategory: body.category,
			linksCategory: links.category,
		});
		report.receivedAt = "";
		goldens[name] = {
			parsed: {
				from: email.from,
				to: email.to,
				subject: email.subject,
				messageId: email.messageId,
				text: email.text,
				html: email.html,
				headers: Object.entries(email.headers),
				receivedHeaders: email.receivedHeaders,
				connectingIp: email.connectingIp,
				heloDomain: email.heloDomain,
				returnPath: email.returnPath,
				dkimSignatures: email.dkimSignatures,
				rspamdScore: email.rspamdScore,
				rspamdAction: email.rspamdAction,
				rspamdSymbols: email.rspamdSymbols,
				attachments: email.attachments.map((a) => ({
					contentType: a.contentType,
					size: a.size,
				})),
			},
			spf: {
				result: spf.result,
				spfDomain: spf.spfDomain,
				spfRecord: spf.spfRecord,
			},
			dkim: { result: dkim.result, domain: dkim.domain, aligned: dkim.aligned },
			dmarc: { result: dmarc.result, policy: dmarc.policy },
			links: {
				totalLinks: links.totalLinks,
				brokenLinks: links.brokenLinks,
				shorteners: links.shorteners,
				insecureLinks: links.insecureLinks,
			},
			report,
		};
	} catch (error) {
		goldens[name] = { error: (error as Error).message };
	}
}

const dir = import.meta.dir;
writeFileSync(
	join(dir, "corpus.json"),
	`${JSON.stringify(corpus, null, "\t")}\n`,
);
writeFileSync(
	join(dir, "dns.json"),
	`${JSON.stringify(fixtures, null, "\t")}\n`,
);
writeFileSync(
	join(dir, "goldens.json"),
	`${JSON.stringify(goldens, null, "\t")}\n`,
);
console.log(`captured ${Object.keys(goldens).length} messages`);
process.exit(0);
