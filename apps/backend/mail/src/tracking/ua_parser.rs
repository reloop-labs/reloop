//! The part of `ua-parser-js` 2.0.9 (`new UAParser(ua).getResult()`) that
//! `lib/engagement-context.ts` reads: `browser.name`, `os.name` and
//! `device.type`. The regex tables are copied from `src/main/ua-parser.js`
//! in the same order, with the same first-match-wins rule (`rgxMapper`).
//!
//! JS regexes without the `u` flag: `\w`, `\d`, `\b` and `/i` are ASCII, so
//! the patterns run as byte regexes with `(?i-u)`. The `regex` crate has no
//! lookaround or backreferences; the ~30 patterns that use them are written
//! as a regex plus a check ([`find_with`]) that gives the same match
//! (outcome) as the JS backtracking engine. Device model/vendor and
//! versions are not needed and not extracted.

use std::sync::LazyLock;

use regex::bytes::{Captures, Regex};

/// `UA_MAX_LENGTH`: `setUA` keeps the first 500 UTF-16 units.
const UA_MAX_LENGTH: usize = 500;

/// What `getResult()` gives the engagement code.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct UaResult {
	pub browser_name: Option<String>,
	pub os_name: Option<String>,
	/// `mobile`, `tablet`, `smarttv`, ... (`None` when unknown).
	pub device_type: Option<DeviceType>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DeviceType {
	Mobile,
	Tablet,
	/// smarttv, console, wearable, xr, embedded: neither mobile nor tablet.
	Other,
}

/// Captured groups; `[0]` is the whole match.
type Groups = Vec<Option<String>>;

type CustomFn = Box<dyn Fn(&[u8]) -> Option<Groups> + Send + Sync>;

enum Matcher {
	Re(Regex),
	Custom(CustomFn),
}

impl Matcher {
	fn exec(&self, ua: &[u8]) -> Option<Groups> {
		match self {
			Self::Re(re) => re.captures(ua).map(|c| groups(&c)),
			Self::Custom(f) => f(ua),
		}
	}
}

fn groups(c: &Captures<'_>) -> Groups {
	c.iter()
		.map(|m| m.map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned()))
		.collect()
}

/// A JS pattern as a byte regex: `(?i-u)`, `\/` unescaped.
fn re(pattern: &str) -> Regex {
	// `\/` needs no escape; in a JS class a `-` after `\w`/`\d`/`\s` is a
	// literal, which Rust wants escaped.
	let pattern = pattern
		.replace(r"\/", "/")
		.replace(r"\w-", r"\w\-")
		.replace(r"\d-", r"\d\-")
		.replace(r"\s-", r"\s\-");
	Regex::new(&format!("(?i-u){pattern}"))
		.unwrap_or_else(|e| panic!("ua-parser pattern {pattern}: {e}"))
}

fn r(pattern: &str) -> Matcher {
	Matcher::Re(re(pattern))
}

fn custom(f: impl Fn(&[u8]) -> Option<Groups> + Send + Sync + 'static) -> Matcher {
	Matcher::Custom(Box::new(f))
}

/// The first match of `re` (leftmost start first) that passes `check`,
/// trying later start positions when it fails, like a backtracking engine
/// does when a lookaround fails.
fn find_with<'h>(
	re: &Regex,
	text: &'h [u8],
	check: impl Fn(&Captures<'h>) -> bool,
) -> Option<Captures<'h>> {
	let mut pos = 0;
	while pos <= text.len() {
		let c = re.captures_at(text, pos)?;
		if check(&c) {
			return Some(c);
		}
		pos = c.get(0).map_or(text.len(), |m| m.start()) + 1;
	}
	None
}

fn lower(bytes: &[u8]) -> Vec<u8> {
	bytes.to_ascii_lowercase()
}

/// `needle` (lowercase) occurs in `haystack`, ignoring ASCII case.
fn contains_ci(haystack: &[u8], needle: &str) -> bool {
	let needle = needle.as_bytes();
	needle.is_empty()
		|| haystack
			.windows(needle.len())
			.any(|w| w.eq_ignore_ascii_case(needle))
}

fn starts_with_ci(haystack: &[u8], needle: &str) -> bool {
	haystack
		.get(..needle.len())
		.is_some_and(|h| h.eq_ignore_ascii_case(needle.as_bytes()))
}

/// `(?!.+word)` at `at`: false when `word` occurs at `at + 1` or later
/// (`.` does not cross a line break).
fn not_followed_later(text: &[u8], at: usize, words: &[&str]) -> bool {
	let rest = text.get(at..).unwrap_or_default();
	let line = rest
		.iter()
		.position(|b| *b == b'\n' || *b == b'\r')
		.map_or(rest, |end| &rest[..end]);
	let later = line.get(1..).unwrap_or_default();
	!words.iter().any(|w| contains_ci(later, w))
}

fn is_word(b: u8) -> bool {
	b.is_ascii_alphanumeric() || b == b'_'
}

// ─── Browser ────────────────────────────────────────────────────────────

enum Name {
	Const(&'static str),
	Group(usize),
	/// `[NAME, /(.+)/, '$1<suffix>']`.
	Suffix(usize, &'static str),
	/// `[NAME, /N/, 'R']` (Windows RT).
	WindowsRt(usize),
}

impl Name {
	fn resolve(&self, g: &Groups) -> Option<String> {
		let group = |i: usize| g.get(i).cloned().flatten();
		match self {
			Self::Const(name) => Some((*name).to_string()),
			Self::Group(i) => group(*i),
			Self::Suffix(i, suffix) => group(*i)
				.filter(|v| !v.is_empty())
				.map(|v| format!("{v}{suffix}")),
			Self::WindowsRt(i) => group(*i).map(|v| v.replacen('N', "R", 1)),
		}
	}
}

/// `(atlas|flock|...|whale(?!.+naver)|...|(?=comodo_)?dragon|...)\/v?([-\w\.]+)`.
fn browser_atlas() -> Matcher {
	let re = re(
		r"(atlas|flock|rockmelt|midori|epiphany|silk|skyfire|bolt|iron|vivaldi|iridium|phantomjs|bowser|qupzilla|falkon|rekonq|puffin|whale|qqbrowserlite|duckduckgo|klar|helio|dragon|otter|dooble|(?:hi|lg |ovi|qute)browser|palemoon)\/v?([-\w\.]+)",
	);
	custom(move |ua| {
		find_with(&re, ua, |c| {
			let name = c.get(1).expect("group 1");
			!name.as_bytes().eq_ignore_ascii_case(b"whale")
				|| not_followed_later(ua, name.end(), &["naver"])
		})
		.map(|c| groups(&c))
	})
}

/// `m?(qqbrowser|2345(?=browser|chrome|explorer))\w*[\/ ]?v?([\w\.]+)`.
fn browser_2345() -> Matcher {
	let re = re(r"m?(?:(qqbrowser)|(2345)(?:browser|chrome|explorer))\w*[\/ ]?v?([\w\.]+)");
	custom(move |ua| {
		re.captures(ua).map(|c| {
			let g = groups(&c);
			vec![
				g[0].clone(),
				g[1].clone().or_else(|| g[2].clone()),
				g[3].clone(),
			]
		})
	})
}

/// `(lbbrowser|luakit|rekonq|steam(?= (clie|tenf|gameo)))`.
fn browser_steam() -> Matcher {
	let re = re(r"(lbbrowser|luakit|rekonq)|(steam) (?:clie|tenf|gameo)");
	custom(move |ua| {
		re.captures(ua).map(|c| {
			let g = groups(&c);
			vec![g[0].clone(), g[1].clone().or_else(|| g[2].clone())]
		})
	})
}

/// `ome\/([\w\.]+).+(iron(?= saf)|360(?=[es]e$))`: `[VERSION, NAME]`.
fn browser_iron() -> Matcher {
	let re = re(r"ome\/([\w\.]+).+(?:(iron) saf|(360)[es]e$)");
	custom(move |ua| {
		re.captures(ua).map(|c| {
			let g = groups(&c);
			vec![
				g[0].clone(),
				g[1].clone(),
				g[2].clone().or_else(|| g[3].clone()),
			]
		})
	})
}

/// `((?:fban\/fbios|fb_iab\/fb4a)(?!.+fbav)|;fbav\/([\w\.]+);)`.
fn browser_facebook() -> Matcher {
	let app = re(r"(?:fban\/fbios|fb_iab\/fb4a)");
	let fbav = re(r";fbav\/([\w\.]+);");
	custom(move |ua| {
		let hit = find_with(&app, ua, |c| {
			not_followed_later(ua, c.get(0).expect("match").end(), &["fbav"])
		})
		.is_some()
			|| fbav.is_match(ua);
		hit.then(|| vec![Some(String::new())])
	})
}

/// `(mozilla)\/([\w\.]+(?= .+rv\:.+gecko\/\d+)|[0-4][\w\.]+(?!.+compatible))`.
fn browser_mozilla() -> Matcher {
	let start = re(r"(mozilla)\/");
	let run = re(r"^[\w\.]+");
	let gecko = re(r"^ .+rv:.+gecko\/\d");
	custom(move |ua| {
		let mut pos = 0;
		while let Some(c) = start.captures_at(ua, pos) {
			let m = c.get(0).expect("match");
			pos = m.start() + 1;
			let after = m.end();
			// Alternative 1: the whole word run, then ` ... rv: ... gecko/N`.
			if let Some(word) = run.find(&ua[after..]) {
				let end = after + word.end();
				if gecko.is_match(&ua[end..]) {
					return Some(vec![Some(String::new()), Some(text(c.get(1)))]);
				}
			}
			// Alternative 2: `[0-4]` and a word run not followed by `compatible`.
			if ua.get(after).is_some_and(|b| (b'0'..=b'4').contains(b))
				&& let Some(word) = run.find(&ua[after + 1..])
			{
				let end = after + 1 + word.end();
				if not_followed_later(ua, end, &["compatible"]) {
					return Some(vec![Some(String::new()), Some(text(c.get(1)))]);
				}
			}
		}
		None
	})
}

fn text(m: Option<regex::bytes::Match<'_>>) -> String {
	m.map(|m| String::from_utf8_lossy(m.as_bytes()).into_owned())
		.unwrap_or_default()
}

static BROWSER: LazyLock<Vec<(Vec<Matcher>, Name)>> = LazyLock::new(|| {
	use Name::*;
	vec![
		// Most common regardless engine
		(
			vec![r(r"\b(?:crmo|crios)\/([\w\.]+)")],
			Const("Mobile Chrome"),
		),
		(vec![r(r"webview.+edge\/([\w\.]+)")], Const("Edge WebView")),
		(vec![r(r"edg(?:e|ios|a)?\/([\w\.]+)")], Const("Edge")),
		// Presto based
		(
			vec![
				r(r"(opera mini)\/([-\w\.]+)"),
				r(r"(opera [mobiletab]{3,6})\b.+version\/([-\w\.]+)"),
				r(r"(opera)(?:.+version\/|[\/ ]+)([\w\.]+)"),
			],
			Group(1),
		),
		(vec![r(r"opios[\/ ]+([\w\.]+)")], Const("Opera Mini")),
		(vec![r(r"\bop(?:rg)?x\/([\w\.]+)")], Const("Opera GX")),
		(vec![r(r"\bopr\/([\w\.]+)")], Const("Opera")),
		// Mixed
		(
			vec![r(r"\bb[ai]*d(?:uhd|[ub]*[aekoprswx]{5,6})[\/ ]?([\w\.]+)")],
			Const("Baidu"),
		),
		(
			vec![r(r"\b(?:mxbrowser|mxios|myie2)\/?([-\w\.]*)\b")],
			Const("Maxthon"),
		),
		(
			vec![
				r(r"(kindle)\/([\w\.]+)"),
				r(r"(lunascape|maxthon|netfront|jasmine|blazer|sleipnir)[\/ ]?([\w\.]*)"),
				r(r"(avant|iemobile|slim(?:browser|boat|jet))[\/ ]?([\d\.]*)"),
				r(r"(?:ms|\()(ie) ([\w\.]+)"),
				browser_atlas(),
				r(r"(brave)(?: chrome)?\/([\d\.]+)"),
				r(r"(aloha|heytap|ovi|115|surf|qwant)browser\/([\d\.]+)"),
				r(r"(qwant)(?:ios|mobile)\/([\d\.]+)"),
				r(r"(ecosia|weibo)(?:__| \w+@)([\d\.]+)"),
			],
			Group(1),
		),
		(vec![r(r"quark(?:pc)?\/([-\w\.]+)")], Const("Quark")),
		(vec![r(r"\bddg\/([\w\.]+)")], Const("DuckDuckGo")),
		(
			vec![r(r"(?:\buc? ?browser|(?:juc.+)ucweb)[\/ ]?([\w\.]+)")],
			Const("UCBrowser"),
		),
		(
			vec![
				r(r"microm.+\bqbcore\/([\w\.]+)"),
				r(r"\bqbcore\/([\w\.]+).+microm"),
				r(r"micromessenger\/([\w\.]+)"),
			],
			Const("WeChat"),
		),
		(vec![r(r"konqueror\/([\w\.]+)")], Const("Konqueror")),
		(
			vec![r(r"trident.+rv[: ]([\w\.]{1,9})\b.+like gecko")],
			Const("IE"),
		),
		(vec![r(r"ya(?:search)?browser\/([\w\.]+)")], Const("Yandex")),
		(
			vec![r(r"slbrowser\/([\w\.]+)")],
			Const("Smart Lenovo Browser"),
		),
		(
			vec![r(r"(av(?:ast|g|ira))\/([\w\.]+)")],
			Suffix(1, " Secure Browser"),
		),
		(
			vec![r(r"norton\/([\w\.]+)")],
			Const("Norton Private Browser"),
		),
		(vec![r(r"\bfocus\/([\w\.]+)")], Const("Firefox Focus")),
		(vec![r(r" mms\/([\w\.]+)$")], Const("Opera Neon")),
		(vec![r(r" opt\/([\w\.]+)$")], Const("Opera Touch")),
		(vec![r(r"coc_coc\w+\/([\w\.]+)")], Const("Coc Coc")),
		(vec![r(r"dolfin\/([\w\.]+)")], Const("Dolphin")),
		(vec![r(r"coast\/([\w\.]+)")], Const("Opera Coast")),
		(vec![r(r"miuibrowser\/([\w\.]+)")], Const("MIUI Browser")),
		(vec![r(r"fxios\/([\w\.-]+)")], Const("Mobile Firefox")),
		(vec![r(r"\bqihoobrowser\/?([\w\.]*)")], Const("360")),
		(vec![r(r"\b(qq)\/([\w\.]+)")], Suffix(1, "Browser")),
		(
			vec![r(r"(oculus|sailfish|huawei|vivo|pico)browser\/([\w\.]+)")],
			Suffix(1, " Browser"),
		),
		(
			vec![r(r"samsungbrowser\/([\w\.]+)")],
			Const("Samsung Internet"),
		),
		(vec![r(r"metasr[\/ ]?([\d\.]+)")], Const("Sogou Explorer")),
		(vec![r(r"(sogou)mo\w+\/([\d\.]+)")], Const("Sogou Mobile")),
		(
			vec![
				r(r"(electron)\/([\w\.]+) safari"),
				r(r"(tesla)(?: qtcarbrowser|\/(20\d\d\.[-\w\.]+))"),
				browser_2345(),
			],
			Group(1),
		),
		(vec![browser_steam()], Group(1)),
		(vec![browser_iron()], Group(2)),
		// WebView
		(vec![browser_facebook()], Const("Facebook")),
		(
			vec![
				r(r"(kakao(?:talk|story))[\/ ]([\w\.]+)"),
				r(r"(naver)\(.*?(\d+\.[\w\.]+).*\)"),
				r(r"(daum)apps[\/ ]([\w\.]+)"),
				r(r"safari (line)\/([\w\.]+)"),
				r(r"\b(line)\/([\w\.]+)\/iab"),
				r(r"(alipay)client\/([\w\.]+)"),
				r(r"(twitter)(?:and| f.+e\/([\w\.]+))"),
				r(r"(bing)(?:web|sapphire)\/([\w\.]+)"),
				r(r"(instagram|snapchat|klarna)[\/ ]([-\w\.]+)"),
			],
			Group(1),
		),
		(vec![r(r"\bgsa\/([\w\.]+) .*safari\/")], Const("GSA")),
		(
			vec![r(r"(?:musical_ly|trill)(?:.+app_?version\/|_)([\w\.]+)")],
			Const("TikTok"),
		),
		(vec![r(r"\[(linkedin)app\]")], Group(1)),
		(
			vec![r(r"(zalo(?:app)?)[\/\sa-z]*([\w\.-]+)")],
			Const("Zalo"),
		),
		(vec![r(r"(chromium)[\/ ]([-\w\.]+)")], Group(1)),
		(vec![r(r"ome-(lighthouse)$")], Group(1)),
		(
			vec![r(r"headlesschrome(?:\/([\w\.]+)| )")],
			Const("Chrome Headless"),
		),
		(
			vec![r(r"wv\).+chrome\/([\w\.]+).+edgw\/")],
			Const("Edge WebView2"),
		),
		(
			vec![r(r" wv\).+(chrome)\/([\w\.]+)")],
			Const("Chrome WebView"),
		),
		(
			vec![r(r"droid.+ version\/([\w\.]+)\b.+(?:mobile safari|safari)")],
			Const("Android Browser"),
		),
		(vec![r(r"chrome\/([\w\.]+) mobile")], Const("Mobile Chrome")),
		(
			vec![r(
				r"(chrome|omniweb|arora|[tizenoka]{5} ?browser)\/v?([\w\.]+)",
			)],
			Group(1),
		),
		(
			vec![r(r"version\/([\w\.\,]+) .*mobile(?:\/\w+ | ?)safari")],
			Const("Mobile Safari"),
		),
		(
			vec![r(r"iphone .*mobile(?:\/\w+ | ?)safari")],
			Const("Mobile Safari"),
		),
		(vec![r(r"version\/([\w\.\,]+) .*(safari)")], Group(2)),
		(
			vec![r(r"webkit.+?(mobile ?safari|safari)(\/[\w\.]+)")],
			Group(1),
		),
		(vec![r(r"(webkit|khtml)\/([\w\.]+)")], Group(1)),
		// Gecko based
		(
			vec![r(r"(?:mobile|tablet);.*(firefox)\/([\w\.-]+)")],
			Const("Mobile Firefox"),
		),
		(
			vec![r(r"(navigator|netscape\d?)\/([-\w\.]+)")],
			Const("Netscape"),
		),
		(vec![r(r"(wolvic|librewolf)\/([\w\.]+)")], Group(1)),
		(
			vec![r(r"mobile vr; rv:([\w\.]+)\).+firefox")],
			Const("Firefox Reality"),
		),
		(
			vec![
				r(r"ekiohf.+(flow)\/([\w\.]+)"),
				r(r"(swiftfox)"),
				r(
					r"(icedragon|iceweasel|camino|chimera|fennec|maemo browser|minimo|conkeror)[\/ ]?([\w\.\+]+)",
				),
				r(
					r"(seamonkey|k-meleon|icecat|iceape|firebird|phoenix|basilisk|waterfox)\/([-\w\.]+)$",
				),
				r(r"(firefox)\/([\w\.]+)"),
				browser_mozilla(),
				// Other
				r(
					r"(amaya|dillo|doris|icab|ladybird|lynx|mosaic|netsurf|obigo|polaris|w3m|(?:go|ice|up)[\. ]?browser)[-\/ ]?v?([\w\.]+)",
				),
				r(r"\b(links) \(([\w\.]+)"),
			],
			Group(1),
		),
		(vec![r(r"(cobalt)\/([\w\.]+)")], Group(1)),
	]
});

// ─── OS ─────────────────────────────────────────────────────────────────

/// `windows nt ?([\d\.\)]*)(?!.+xbox)`.
fn os_windows_nt() -> Matcher {
	let re = re(r"windows nt ?([\d\.\)]*)");
	custom(move |ua| {
		find_with(&re, ua, |c| {
			not_followed_later(ua, c.get(0).expect("match").end(), &["xbox"])
		})
		.map(|c| groups(&c))
	})
}

/// `ios(?=.+ip(?:ad|hone)|.+apple ?tv)[\/ ]([\w\.]+)` (the one lookahead
/// alternative of the iOS pattern).
fn os_ios_lookahead() -> Matcher {
	let device = re(r"ip(?:ad|hone)|apple ?tv");
	let re = re(r"ios[\/ ]([\w\.]+)");
	custom(move |ua| {
		find_with(&re, ua, |c| {
			let after_ios = c.get(0).expect("match").start() + 3;
			// `.+` needs one character first and does not cross a line break.
			let rest = ua.get(after_ios..).unwrap_or_default();
			let line = rest
				.iter()
				.position(|b| *b == b'\n' || *b == b'\r')
				.map_or(rest, |end| &rest[..end]);
			line.get(1..).is_some_and(|later| device.is_match(later))
		})
		.map(|c| groups(&c))
	})
}

/// `(macintosh|mac_powerpc\b)(?!.+(haiku|morphos))`.
fn os_macintosh() -> Matcher {
	let re = re(r"(macintosh|mac_powerpc\b)");
	custom(move |ua| {
		find_with(&re, ua, |c| {
			not_followed_later(ua, c.get(0).expect("match").end(), &["haiku", "morphos"])
		})
		.map(|c| groups(&c))
	})
}

/// `(mageia|vectorlinux|fuchsia|arcaos|arch(?= ?linux))[;l ]([\d\.]*)`.
fn os_mageia() -> Matcher {
	let re = re(r"(mageia|vectorlinux|fuchsia|arcaos|arch)[;l ]([\d\.]*)");
	custom(move |ua| {
		find_with(&re, ua, |c| {
			let name = c.get(1).expect("group 1");
			!name.as_bytes().eq_ignore_ascii_case(b"arch") || {
				let rest = &ua[name.end()..];
				starts_with_ci(rest, " linux") || starts_with_ci(rest, "linux")
			}
		})
		.map(|c| groups(&c))
	})
}

/// The Linux distribution pattern with its trailing `(?!chrom|package)`:
/// it only fails when nothing follows the name before `chrom`/`package`
/// (otherwise the engine backs off a separator and passes).
fn os_distro() -> Matcher {
	let re = re(
		r"([kxln]?ubuntu|debian|suse|opensuse|gentoo|slackware|fedora|mandriva|centos|pclinuxos|red ?hat|zenwalk|linpus|raspbian|plan 9|minix|risc os|contiki|deepin|manjaro|elementary os|sabayon|linspire|knoppix)(?: gnu[\/ ]linux)?(?: enterprise)?(?:[- ]linux)?(?:-gnu)?[-\/ ]?",
	);
	custom(move |ua| {
		find_with(&re, ua, |c| {
			let whole = c.get(0).expect("match");
			let name = c.get(1).expect("group 1");
			whole.end() > name.end() || {
				let rest = &ua[name.end()..];
				!starts_with_ci(rest, "chrom") && !starts_with_ci(rest, "package")
			}
		})
		.map(|c| groups(&c))
	})
}

/// `\b([-frentopcghs]{0,5}bsd|dragonfly)[\/ ]?(?!amd|[ix346]{1,2}86)([\w\.]*)`.
fn os_bsd() -> Matcher {
	let arch = re(r"^(?:amd|[ix346]{1,2}86)");
	let re = re(r"\b([-frentopcghs]{0,5}bsd|dragonfly)[\/ ]?");
	custom(move |ua| {
		find_with(&re, ua, |c| {
			let whole = c.get(0).expect("match");
			let name = c.get(1).expect("group 1");
			whole.end() > name.end() || !arch.is_match(&ua[name.end()..])
		})
		.map(|c| groups(&c))
	})
}

static OS: LazyLock<Vec<(Vec<Matcher>, Name)>> = LazyLock::new(|| {
	use Name::*;
	vec![
		// Windows
		(vec![r(r"(windows nt) (6\.[23]); arm")], WindowsRt(1)),
		(
			vec![
				r(r"(windows (?:phone|mobile|iot))(?: os)?[\/ ]?([\d\.]*( se)?)"),
				r(
					r"(windows)[\/ ](1[01]|2000|3\.1|7|8(\.1)?|9[58]|me|server 20\d\d( r2)?|vista|xp)",
				),
			],
			Group(1),
		),
		(
			vec![
				os_windows_nt(),
				r(r"\bwin(?:3| ?9|n)(?:nt| 9x )?([\d\.;]*)"),
			],
			Const("Windows"),
		),
		(vec![r(r"(windows ce)\/?([\d\.]*)")], Group(1)),
		// iOS/macOS
		(
			vec![
				r(r"[adehimnop]{4,7}\b(?:.*os ([\w]+) like mac|; opera)"),
				r(r"(?:ios;fbsv|ip(?:ad|hone)(?: |.+i(?:pad)?)os|apple ?tv.+ios)[\/ ]([\w\.]+)"),
				os_ios_lookahead(),
				r(r"\btvos ?([\w\.]+)"),
				r(r"cfnetwork\/.+darwin"),
			],
			Const("iOS"),
		),
		(
			vec![r(r"(mac os x) ?([\w\. ]*)"), os_macintosh()],
			Const("macOS"),
		),
		// Google Chromecast
		(
			vec![r(r"android ([\d\.]+).*crkey")],
			Const("Chromecast Android"),
		),
		(
			vec![r(r"fuchsia.*crkey\/([\d\.]+)")],
			Const("Chromecast Fuchsia"),
		),
		(
			vec![r(r"crkey\/([\d\.]+).*devicetype\/smartspeaker")],
			Const("Chromecast SmartSpeaker"),
		),
		(
			vec![r(r"linux.*crkey\/([\d\.]+)")],
			Const("Chromecast Linux"),
		),
		(vec![r(r"crkey\/([\d\.]+)")], Const("Chromecast")),
		// Mobile OSes
		(vec![r(r"droid ([\w\.]+)\b.+(android[- ]x86)")], Group(2)),
		(
			vec![r(r"(ubuntu) ([\w\.]+) like android")],
			Suffix(1, " Touch"),
		),
		(
			vec![
				r(r"(harmonyos)[\/ ]?([\d\.]*)"),
				r(
					r"(android|bada|blackberry|kaios|maemo|meego|openharmony|qnx|rim tablet os|sailfish|series40|symbian|tizen)\w*[-\/\.; ]?([\d\.]*)",
				),
			],
			Group(1),
		),
		(vec![r(r"\(bb(10);")], Const("BlackBerry")),
		(
			vec![r(r"(?:symbian ?os|symbos|s60;|series ?60)[-\/ ]?([\w\.]*)")],
			Const("Symbian"),
		),
		(
			vec![r(
				r"mozilla\/[\d\.]+ \((?:mobile[;\w ]*|tablet|tv|[^\)]*(?:viera|lg(?:l25|-d300)|alcatel ?o.+|y300-f1)); rv:([\w\.]+)\).+gecko\/",
			)],
			Const("Firefox OS"),
		),
		(
			vec![
				r(r"\b(?:hp)?wos(?:browser)?\/([\w\.]+)"),
				r(r"webos(?:[ \/]?\d|\.tv-202[2-9])"),
			],
			Const("webOS"),
		),
		(
			vec![r(r"web0s;.+?(?:chr[o0]me|safari)\/(\d+)")],
			Const("webOS"),
		),
		(
			vec![r(r"watch(?: ?os[,\/ ]|\d,\d\/)([\d\.]+)")],
			Const("watchOS"),
		),
		// Google ChromeOS
		(
			vec![r(r"cros [\w]+(?:\)| ([\w\.]+)\b)")],
			Const("Chrome OS"),
		),
		// Smart TVs
		(vec![r(r"kepler ([\w\.]+); (aft|aeo)")], Const("Vega OS")),
		(
			vec![
				r(r"(netrange)mmh"),
				r(r"(nettv)\/(\d+\.[\w\.]+)"),
				// Console
				r(r"(nintendo|playstation) (\w+)"),
				r(r"(xbox); +xbox ([^\);]+)"),
				r(r"(pico) .+os([\w\.]+)"),
				// Other
				r(r"\b(joli|palm)\b ?(?:os)?\/?([\w\.]*)"),
				r(r"linux.+(mint)[\/\(\) ]?([\w\.]*)"),
				os_mageia(),
				os_distro(),
				r(r"((?:open)?solaris)[-\/ ]?([\w\.]*)"),
				r(r"\b(aix)[; ]([1-9\.]{0,4})"),
				r(r"(hurd|linux|morphos)(?: (?:arm|x86|ppc)\w*| ?)([\w\.]*)"),
				r(r"(gnu) ?([\w\.]*)"),
				os_bsd(),
				r(r"(haiku) ?(r\d)?"),
			],
			Group(1),
		),
		(vec![r(r"(sunos) ?([\d\.]*)")], Const("Solaris")),
		(
			vec![
				r(r"\b(beos|os\/2|amigaos|openvms|hp-ux|serenityos)"),
				r(r"(unix) ?([\w\.]*)"),
			],
			Group(1),
		),
	]
});

// ─── Device type ────────────────────────────────────────────────────────

enum TypeSpec {
	/// `[TYPE, X]` (or no TYPE prop: `None`).
	Fixed(Option<DeviceType>),
	/// `[TYPE, strMapper, { mobile: 'Mobile', xr: 'VR', '*': tablet }]` on
	/// group 2 (generic Android).
	GenericAndroid,
	/// itel: `{ tablet: ['p10001l', 'w7001'], '*': 'mobile' }` on group 3.
	Itel,
}

impl TypeSpec {
	fn resolve(&self, g: &Groups) -> Option<DeviceType> {
		let group = |i: usize| {
			g.get(i)
				.cloned()
				.flatten()
				.unwrap_or_default()
				.to_lowercase()
		};
		match self {
			Self::Fixed(t) => *t,
			Self::GenericAndroid => Some(match group(2).as_str() {
				"mobile" => DeviceType::Mobile,
				"vr" => DeviceType::Other,
				_ => DeviceType::Tablet,
			}),
			Self::Itel => Some(match group(3).as_str() {
				"p10001l" | "w7001" => DeviceType::Tablet,
				_ => DeviceType::Mobile,
			}),
		}
	}
}

/// A pattern plus a check on the match.
fn checked(pattern: &str, check: fn(&[u8], &Captures<'_>) -> bool) -> Matcher {
	let re = re(pattern);
	custom(move |ua| find_with(&re, ua, |c| check(ua, c)).map(|c| groups(&c)))
}

fn group_end(c: &Captures<'_>, i: usize) -> usize {
	c.get(i).map_or(0, |m| m.end())
}

fn group_bytes<'h>(c: &Captures<'h>, i: usize) -> &'h [u8] {
	c.get(i).map_or(&[][..], |m| m.as_bytes())
}

/// Sony: `droid.+; (...)(?= bui|\).+chrome\/(?![1-6]{0,1}\d\.))`.
fn device_sony() -> Matcher {
	checked(
		r"; (a?\d[0-2]{2}so|[c-g]\d{4}|so[-gl]\w+|xq-\w\w\d\d)",
		|ua, c| {
			let start = c.get(0).expect("match").start();
			// `droid.+` before `; `: "droid" ending at least one byte earlier.
			let before = &ua[..start.saturating_sub(1)];
			if start == 0 || !contains_ci(before, "droid") {
				return false;
			}
			let after = &ua[group_end(c, 1)..];
			if starts_with_ci(after, " bui") {
				return true;
			}
			if !after.starts_with(b")") {
				return false;
			}
			let lowered = lower(after);
			(2..lowered.len()).any(|i| {
				lowered[i..].starts_with(b"chrome/") && {
					let v = &lowered[i + 7..];
					let digit = |k: usize| v.get(k).is_some_and(u8::is_ascii_digit);
					let old = (v.first().is_some_and(|b| (b'1'..=b'6').contains(b))
						&& digit(1)
						&& v.get(2) == Some(&b'.'))
						|| (digit(0) && v.get(1) == Some(&b'.'));
					!old
				}
			})
		},
	)
}

/// `\blg[-e;\/ ]+(?!.*(?:browser|netcast|android tv|watch|webos))(\w+)`.
fn device_lg() -> Matcher {
	checked(r"\blg[-e;\/ ]+", |ua, c| {
		let m = c.get(0).expect("match");
		(m.start() + 3..=m.end()).rev().any(|k| {
			let rest = &ua[k..];
			let line = rest
				.iter()
				.position(|b| *b == b'\n' || *b == b'\r')
				.map_or(rest, |end| &rest[..end]);
			rest.first().is_some_and(|b| is_word(*b))
				&& !["browser", "netcast", "android tv", "watch", "webos"]
					.iter()
					.any(|w| contains_ci(line, w))
		})
	})
}

/// Xbox: `\b(xbox(?: one)?(?!; xbox))[\); ]`.
fn device_xbox() -> Matcher {
	let re = re(r"\bxbox");
	custom(move |ua| {
		let mut pos = 0;
		while let Some(m) = re.find_at(ua, pos) {
			pos = m.start() + 1;
			let mut ends = Vec::new();
			if starts_with_ci(&ua[m.end()..], " one") {
				ends.push(m.end() + 4);
			}
			ends.push(m.end());
			for end in ends {
				let rest = &ua[end..];
				if !starts_with_ci(rest, "; xbox")
					&& rest
						.first()
						.is_some_and(|b| matches!(b, b')' | b';' | b' '))
				{
					return Some(vec![Some(String::new())]);
				}
			}
		}
		None
	})
}

/// Xiaomi Hongmi numeric models: `\b; (\w+) build\/hm\1`.
fn device_hongmi() -> Matcher {
	checked(r"\b; (\w+) build\/hm", |ua, c| {
		let model = group_bytes(c, 1);
		ua.get(c.get(0).expect("match").end()..)
			.and_then(|rest| rest.get(..model.len()))
			.is_some_and(|next| next.eq_ignore_ascii_case(model))
	})
}

static DEVICE: LazyLock<Vec<(Vec<Matcher>, TypeSpec)>> = LazyLock::new(|| {
	use DeviceType::{Mobile, Other, Tablet};
	use TypeSpec::{Fixed, GenericAndroid, Itel};
	let mobile = Fixed(Some(Mobile));
	let tablet = || Fixed(Some(Tablet));
	let other = || Fixed(Some(Other));
	vec![
		// Samsung
		(
			vec![r(
				r"\b(sch-i[89]0\d|shw-m380s|sm-[ptx]\w{2,4}|gt-[pn]\d{2,4}|sgh-t8[56]9|nexus 10)",
			)],
			tablet(),
		),
		(
			vec![
				r(r"\b((?:s[cgp]h|gt|sm)-[0-9a-km-qs-z_]\w*|sc[g-]?[\d]+a?|galaxy nexus)"),
				checked(r"samsung[- ]([-\w]+)", |_, c| {
					let model = group_bytes(c, 1);
					!starts_with_ci(model, "sm-l")
						&& !starts_with_ci(model, "sm-r")
						&& !starts_with_ci(model, "browser")
				}),
				r(r"sec-(sgh\w+)"),
			],
			Fixed(Some(Mobile)),
		),
		// Apple
		(
			vec![r(r"(?:\/|\()(ip(?:hone|od)[\w, ]*)[\/\);]")],
			Fixed(Some(Mobile)),
		),
		(
			vec![
				r(r"\b(?:ios|apple\w+)\/.+[\(\/](ipad)"),
				r(r"\b(ipad)[\d,]*[;\] ].+(mac |i(pad)?)os"),
			],
			tablet(),
		),
		(vec![r(r"(macintosh);")], Fixed(None)),
		// Sharp
		(
			vec![r(r"\b(sh-?[altvz]?\d\d[a-ekm]?)")],
			Fixed(Some(Mobile)),
		),
		// Honor
		(
			vec![r(
				r"\b((?:brt|eln|hey2?|gdi|jdn)-a?[lnw]09|(?:ag[rm]3?|jdn2|kob2)-a?[lw]0[09]hn)(?: bui|\)|;)",
			)],
			tablet(),
		),
		(vec![r(r"honor([-\w ]+)[;\)]")], Fixed(Some(Mobile))),
		// Huawei
		(
			vec![
				checked(
					r"\b((?:ag[rs][2356]?k?|bah[234]?|bg[2o]|bt[kv]|cmr|cpn|db[ry]2?|jdn2|got|kob2?k?|mon|pce|scm|sht?|[tw]gr|vrd)-[ad]?[lw][0125][09]b?|605hw|bg2-u03|(?:gem|fdr|m2|ple|t1)-[7a]0[1-4][lu]|t1-a2[13][lw])\b",
					|ua, c| not_followed_later(ua, group_end(c, 0), &["d/s"]),
				),
				checked(r"\b(mediapad(?:[\w\. ]*\w)?)(?: bui|\))", |ua, c| {
					not_followed_later(ua, group_end(c, 1), &["d/s"])
				}),
			],
			tablet(),
		),
		(
			vec![
				r(r"(?:huawei) ?([-\w ]+)[;\)]"),
				checked(
					r"\b(nexus 6p|\w{2,4}e?-[atu]?[ln][\dx][\dc][adnt]?)\b",
					|ua, c| not_followed_later(ua, group_end(c, 0), &["d/s"]),
				),
			],
			Fixed(Some(Mobile)),
		),
		// Xiaomi
		(
			vec![
				r(r"oid[^\)]+; (2[\dbc]{4}(182|283|rp\w{2})[cgl]|m2105k81a?c)(?: bui|\))"),
				r(r"\b(?:xiao)?((?:red)?mi[-_ ]?pad[\w- ]*)(?: bui|\))"),
			],
			tablet(),
		),
		(
			vec![
				device_hongmi(),
				r(r"\b(hm[-_ ]?note?[_ ]?(?:\d\w)?) bui"),
				r(
					r"oid[^\)]+; (redmi[\-_ ]?(?:note|k)?[\w_ ]+|m?[12]\d[01]\d\w{3,6}|poco[\w ]+|(shark )?\w{3}-[ah]0|qin ?[1-3](s\+|ultra| pro)?)( bui|; wv|\))",
				),
				r(
					r"\b(mi[-_ ]?(?:a\d|one|one[_ ]plus|note|max|cc)?[_ ]?(?:\d{0,2}\w?)[_ ]?(?:plus|se|lite|pro)?( 5g|lte)?)(?: bui|\))",
				),
				r(r" ([\w ]+) miui\/v?\d"),
			],
			Fixed(Some(Mobile)),
		),
		// OnePlus
		(
			vec![
				r(
					r"droid.+; (cph2[3-6]\d[13579]|((gm|hd)19|(ac|be|in|kb)20|(d[en]|eb|le|mt)21|ne22)[0-2]\d|p[g-l]\w[1m]10)\b",
				),
				r(r"(?:one)?(?:plus)? (a\d0\d\d)(?: b|\))"),
			],
			Fixed(Some(Mobile)),
		),
		// OPPO
		(
			vec![
				r(r"; (\w+) bui.+ oppo"),
				r(r"\b(cph[12]\d{3}|p(?:af|c[al]|d\w|e[ar])[mt]\d0|x9007|a101op)\b"),
			],
			Fixed(Some(Mobile)),
		),
		(vec![r(r"\b(opd2(\d{3}a?))(?: bui|\))")], tablet()),
		// BLU
		(
			vec![r(
				r"(vivo (5r?|6|8l?|go|one|s|x[il]?[2-4]?)[\w\+ ]*)(?: bui|\))",
			)],
			Fixed(Some(Mobile)),
		),
		// Vivo
		(
			vec![
				r(r"; vivo (\w+)(?: bui|\))"),
				r(r"\b(v[12]\d{3}\w?[at])(?: bui|;)"),
			],
			Fixed(Some(Mobile)),
		),
		// Realme
		(
			vec![r(r"\b(rmx[1-3]\d{3})(?: bui|;|\))")],
			Fixed(Some(Mobile)),
		),
		// Lenovo
		(
			vec![
				r(
					r"(ideatab[-\w ]+|602lv|d-42a|a101lv|a2109a|a3500-hv|s[56]000|pb-6505[my]|tb-?x?\d{3,4}(?:f[cu]|xu|[av])|yt\d?-[jx]?\d+[lfmx])( bui|;|\)|\/)",
				),
				r(r"lenovo ?(b[68]0[08]0-?[hf]?|tab(?:[\w- ]+?)|tb[\w-]{6,7})( bui|;|\)|\/)"),
			],
			tablet(),
		),
		(
			vec![r(r"lenovo[-_ ]?([-\w ]+?)(?: bui|\)|\/)")],
			Fixed(Some(Mobile)),
		),
		// Motorola
		(
			vec![
				r(r"\b(milestone|droid(?:[2-4x]| (?:bionic|x2|pro|razr))?:?( 4g)?)\b[\w ]+build\/"),
				r(r"\bmot(?:orola)?[- ]([\w\s]+)(\)| bui)"),
				// `moto(?! 360)[-\w\(\) ]+(?= bui|\))`
				checked(r"moto[-\w\(\) ]+(?: bui|\))", |ua, c| {
					!starts_with_ci(&ua[c.get(0).expect("match").start() + 4..], " 360")
				}),
				r(r"(?:xt\d{3,4}[cgkosw\+]?[-\d]*|nexus 6)(?: bui|\))"),
			],
			Fixed(Some(Mobile)),
		),
		(vec![r(r"\b(mz60\d|xoom[2 ]{0,2}) build\/")], tablet()),
		// LG
		(
			vec![r(
				r"\b(?:lg)?([vl]k\-?\d{3}) bui| 3\.[-\w; ]{10}lg?-([06cv9]{3,4})",
			)],
			tablet(),
		),
		(
			vec![
				r(r"lm(?:-?f100[nv]?|-[\w\.]+)(?: bui|\))|nexus [45]"),
				device_lg(),
				r(r"\blg-?([\d\w]+) bui"),
			],
			Fixed(Some(Mobile)),
		),
		// Nokia
		(vec![r(r"(nokia) (t[12][01])")], tablet()),
		(
			vec![
				r(r"(?:maemo|nokia).*(n900|lumia \d+|rm-\d+)"),
				r(r"nokia[-_ ]?(([-\w\. ]*?))( bui|\)|;|\/)"),
			],
			Fixed(Some(Mobile)),
		),
		// Google
		(vec![r(r"(pixel (c|tablet))\b")], tablet()),
		(
			vec![r(
				r"droid.+;(?: google)? (g(01[13]a|020[aem]|025[jn]|1b60|1f8f|2ybb|4s1m|576d|5nz6|8hhn|8vou|a02099|c15s|d1yq|e2ae|ec77|gh2x|kv4x|p4bc|pj41|r83y|tt9q|ur25|wvk6)|pixel[\d ]*a?( pro)?( xl)?( fold)?( \(5g\))?)( bui|\))",
			)],
			Fixed(Some(Mobile)),
		),
		(vec![r(r"(google) (pixelbook( go)?)")], Fixed(None)),
		// Sony
		(vec![device_sony()], Fixed(Some(Mobile))),
		(
			vec![r(r"sony tablet [ps]"), r(r"\b(?:sony)?sgp\w+(?: bui|\))")],
			tablet(),
		),
		// Amazon
		(
			vec![
				r(r"(alexa)webm"),
				// `(kf[a-z]{2}wi|aeo(?!bc)\w\w)( bui|\))`
				checked(r"(kf[a-z]{2}wi|aeo\w\w)( bui|\))", |_, c| {
					let model = group_bytes(c, 1);
					!(starts_with_ci(model, "aeo") && model[3..].eq_ignore_ascii_case(b"bc"))
				}),
				r(r"(kf[a-z]+)( bui|\)).+silk\/"),
			],
			tablet(),
		),
		(
			vec![r(r"((?:sd|kf)[0349hijorstuw]+)( bui|\)).+silk\/")],
			Fixed(Some(Mobile)),
		),
		// BlackBerry
		(vec![r(r"(playbook);[-\w\),; ]+(rim)")], tablet()),
		(
			vec![
				r(r"\b((?:bb[a-f]|st[hv])100-\d)"),
				r(r"(?:blackberry|\(bb10;) (\w+)"),
			],
			Fixed(Some(Mobile)),
		),
		// Asus
		(
			vec![r(
				r"(?:\b|asus_)(transfo[prime ]{4,10} \w+|eeepc|slider \w+|nexus 7|padfone|p00[cj])",
			)],
			tablet(),
		),
		(
			vec![r(r" (z[bes]6[027][012][km][ls]|zenfone \d\w?)\b")],
			Fixed(Some(Mobile)),
		),
		// HTC
		(vec![r(r"(nexus 9)")], tablet()),
		(
			vec![
				// `(htc)[-;_ ]{1,2}([\w ]+(?=\)| bui)|\w+)`
				r(r"(htc)[-;_ ]{1,2}(?:[\w ]+(?:\)| bui)|\w)"),
				// ZTE
				r(r"(zte)[- ]([\w ]+?)(?: bui|\/|\))"),
				// `(alcatel|geeksphone|nexian|panasonic(?!(?:;|\.))|sony(?!-bra))[-_ ]?([-\w]*)`
				checked(r"(alcatel|geeksphone|nexian|panasonic|sony)", |ua, c| {
					let name = c.get(1).expect("group 1");
					let rest = &ua[name.end()..];
					if name.as_bytes().eq_ignore_ascii_case(b"panasonic") {
						return !matches!(rest.first(), Some(b';' | b'.'));
					}
					if name.as_bytes().eq_ignore_ascii_case(b"sony") {
						return !starts_with_ci(rest, "-bra");
					}
					true
				}),
			],
			Fixed(Some(Mobile)),
		),
		// TCL
		(
			vec![
				r(r"tcl (xess p17aa)"),
				r(
					r"droid [\w\.]+; ((?:8[14]9[16]|9(?:0(?:48|60|8[01])|1(?:3[27]|66)|2(?:6[69]|9[56])|466))[gqswx])(_\w(\w|\w\w))?(\)| bui)",
				),
			],
			tablet(),
		),
		(
			vec![r(
				r"droid [\w\.]+; (418(?:7d|8v)|5087z|5102l|61(?:02[dh]|25[adfh]|27[ai]|56[dh]|59k|65[ah])|a509dl|t(?:43(?:0w|1[adepqu])|50(?:6d|7[adju])|6(?:09dl|10k|12b|71[efho]|76[hjk])|7(?:66[ahju]|67[hw]|7[045][bh]|71[hk]|73o|76[ho]|79w|81[hks]?|82h|90[bhsy]|99b)|810[hs]))(_\w(\w|\w\w))?(\)| bui)",
			)],
			Fixed(Some(Mobile)),
		),
		// itel
		(vec![r(r"(itel) ((\w+))")], Itel),
		// Acer
		(vec![r(r"droid.+; ([ab][1-7]-?[0178a]\d\d?)")], tablet()),
		// Meizu
		(
			vec![r(r"droid.+; (m[1-5] note) bui"), r(r"\bmz-([-\w]{2,})")],
			Fixed(Some(Mobile)),
		),
		// Ulefone
		(
			vec![r(r"; ((?:power )?armor(?:[\w ]{0,8}))(?: bui|\))")],
			Fixed(Some(Mobile)),
		),
		// Energizer
		(
			vec![
				r(r"; (energy ?\w+)(?: bui|\))"),
				r(r"; energizer ([\w ]+)(?: bui|\))"),
			],
			Fixed(Some(Mobile)),
		),
		// Cat
		(
			vec![
				r(r"; cat (b35);"),
				r(r"; (b15q?|s22 flip|s48c|s62 pro)(?: bui|\))"),
			],
			Fixed(Some(Mobile)),
		),
		// Smartfren
		(
			vec![r(r"((?:new )?andromax[\w- ]+)(?: bui|\))")],
			Fixed(Some(Mobile)),
		),
		// Nothing
		(
			vec![r(r"droid.+; (a(in)?(0(15|59|6[35])|142)p?)")],
			Fixed(Some(Mobile)),
		),
		// Archos
		(
			vec![
				r(r"; (x67 5g|tikeasy \w+|ac[1789]\d\w+)( b|\))"),
				r(r"archos ?(5|gamepad2?|([\w ]*[t1789]|hello) ?\d+[\w ]*)( b|\))"),
			],
			tablet(),
		),
		(
			vec![
				r(r"archos ([\w ]+)( b|\))"),
				r(r"; (ac[3-6]\d\w{2,8})( b|\))"),
			],
			Fixed(Some(Mobile)),
		),
		// HMD
		(vec![r(r"; (n159v)")], Fixed(Some(Mobile))),
		// MIXED
		(
			vec![
				r(r"(imo) (tab \w+)"),
				r(r"(infinix|tecno) (x1101b?|p904|dp(7c|8d|10a)( pro)?|p70[1-3]a?|p904|t1101)"),
			],
			tablet(),
		),
		(
			vec![
				// `palm(?=\-)`, `asus(?! zenw)`
				checked(
					r"(blackberry|benq|palm|sonyericsson|acer|asus|dell|jolla|meizu|motorola|polytron|tecno|micromax|advan)[-_ ]?([-\w]*)",
					|ua, c| {
						let name = c.get(1).expect("group 1");
						let rest = &ua[name.end()..];
						if name.as_bytes().eq_ignore_ascii_case(b"palm") {
							return rest.first() == Some(&b'-');
						}
						if name.as_bytes().eq_ignore_ascii_case(b"asus") {
							return !starts_with_ci(rest, " zenw");
						}
						true
					},
				),
				r(r"; (blu|hmd|imo|infinix|lava|oneplus|tcl|wiko)[_ ]([\w\+ ]+?)(?: bui|\)|; r)"),
				r(r"(hp) ([\w ]+\w)"),
				r(r"(microsoft); (lumia[\w ]+)"),
				r(r"(oppo) ?([\w ]+) bui"),
				r(r"(hisense) ([ehv][\w ]+)\)"),
				r(r"droid[^;]+; (philips)[_ ]([sv-x][\d]{3,4}[xz]?)"),
			],
			Fixed(Some(Mobile)),
		),
		(
			vec![
				r(r"(kobo)\s(ereader|touch)"),
				// `(hp).+(touchpad(?!.+tablet)|tablet)`: a touchpad followed
				// by "tablet" still matches through the second alternative.
				r(r"(hp).+(?:touchpad|tablet)"),
				r(r"(kindle)\/([\w\.]+)"),
			],
			tablet(),
		),
		(vec![r(r"(surface duo)")], tablet()),
		(
			vec![r(r"droid [\d\.]+; (fp\du?)(?: b|\))")],
			Fixed(Some(Mobile)),
		),
		// `((?:tegranote|shield t(?!.+d tv))[\w- ]*?)(?: b|\))`
		(
			vec![checked(
				r"(tegranote|shield t)[\w- ]*?(?: b|\))",
				|ua, c| {
					let name = c.get(1).expect("group 1");
					!name.as_bytes().eq_ignore_ascii_case(b"shield t")
						|| not_followed_later(ua, name.end(), &["d tv"])
				},
			)],
			tablet(),
		),
		(vec![r(r"(sprint) (\w+)")], Fixed(Some(Mobile))),
		(vec![r(r"(kin\.[onetw]{3})")], Fixed(Some(Mobile))),
		(
			vec![r(r"droid.+; ([c6]+|et5[16]|mc[239][23]x?|vc8[03]x?)\)")],
			tablet(),
		),
		(
			vec![r(r"droid.+; (ec30|ps20|tc[2-8]\d[kx])\)")],
			Fixed(Some(Mobile)),
		),
		// SMARTTVS, CONSOLES, WEARABLES, XR, EMBEDDED: none is mobile or
		// tablet, so their order among themselves does not change the type.
		(
			vec![
				r(r"(philips)[\w ]+tv"),
				r(r"smart-tv.+(samsung)"),
				r(r"hbbtv.+maple;(\d+)"),
				r(r"(vizio)(?: |.+model\/)(\w+-\w+)"),
				r(r"tcast.+(lg)e?. ([-\w]+)"),
				r(r"(nux; netcast.+smarttv|lg (netcast\.tv-201\d|android tv))"),
				r(r"(apple) ?tv"),
				r(r"crkey.*devicetype\/chromecast"),
				r(r"crkey.*devicetype\/([^/]*)"),
				r(r"fuchsia.*crkey"),
				r(r"crkey"),
				r(r"(portaltv)"),
				r(r"droid.+aft(\w+)( bui|\))"),
				r(r"(shield \w+ tv)"),
				r(r"\(dtv[\);].+(aquos)"),
				r(r"(aquos-tv[\w ]+)\)"),
				r(r"(bravia[\w ]+)( bui|\))"),
				r(r"(mi(tv|box)-?\w+) bui"),
				r(r"Hbbtv.*(technisat) (.*);"),
				r(r"\b(roku)[\dx]*[\)\/]((?:dvp-)?[\d\.]*)"),
				r(r"hbbtv\/\d+\.\d+\.\d+ +\([\w\+ ]*; *([\w\d][^;]*);([^;]*)"),
				// Consoles
				r(r"(playstation \w+)"),
				device_xbox(),
				r(r"(ouya)"),
				r(r"(nintendo) (\w+)"),
				r(r"(retroid) (pocket ([^\)]+))"),
				r(r"(valve).+(steam deck)"),
				r(r"droid.+; ((shield|rgcube|gr0006))( bui|\))"),
				// Wearables
				r(r"\b(sm-[lr]\d\d[0156][fnuw]?s?|gear live)\b"),
				r(r"((pebble))app"),
				r(r"(asus|google|lg|oppo|xiaomi) ((pixel |zen)?watch[\w ]*)( bui|\))"),
				r(r"(ow(?:19|20)?we?[1-3]{1,3})"),
				r(r"(watch)(?: ?os[,\/]|\d,\d\/)[\d\.]+"),
				r(r"(opwwe\d{3})"),
				r(r"(moto 360)"),
				r(r"(smartwatch 3)"),
				r(r"(g watch r)"),
				r(r"droid.+; (wt63?0{2,3})\)"),
				// XR
				r(r"droid.+; (glass) \d"),
				r(r"(pico) ([\w ]+) os\d"),
				r(r"(quest( \d| pro)?s?).+vr"),
				r(r"mobile vr; rv.+firefox"),
				// Embedded
				r(r"(tesla)(?: qtcarbrowser|\/[-\w\.]+)"),
				r(r"(aeobc)\b"),
				r(r"(homepod).+mac os"),
				r(r"windows iot"),
			],
			other(),
		),
		// MIXED (GENERIC)
		(
			vec![r(r"droid.+; ([\w- ]+) (4k|android|smart|google)[- ]?tv")],
			other(),
		),
		(
			vec![r(
				r"\b((4k|android|smart|opera)[- ]?tv|tv; rv:|large screen[\w ]+safari)\b",
			)],
			other(),
		),
		(
			vec![r(
				r"droid .+?; ([^;]+?)(?: bui|; wv\)|\) applew|; hmsc).+?(mobile|vr|\d) safari",
			)],
			GenericAndroid,
		),
		(
			vec![
				r(r"\b(?:tablet|tab)[;\/]"),
				// `\bfocus\/\d(?!.+mobile)`
				checked(r"\bfocus\/\d", |ua, c| {
					not_followed_later(ua, group_end(c, 0), &["mobile"])
				}),
			],
			tablet(),
		),
		(
			vec![r(
				r"phone|mobile(?:[;\/]| [ \w\/\.]*safari)|pda.+windows ce",
			)],
			mobile,
		),
		(vec![r(r"droid .+?; ([\w\. -]+)( bui|\))")], Fixed(None)),
	]
});

/// `rgxMapper` for a name: the first matching pattern decides.
fn map_name(ua: &[u8], table: &[(Vec<Matcher>, Name)]) -> Option<String> {
	for (matchers, name) in table {
		for matcher in matchers {
			if let Some(g) = matcher.exec(ua) {
				return name.resolve(&g);
			}
		}
	}
	None
}

/// `new UAParser(ua).getResult()`, reduced to what engagement reads.
pub fn parse(ua: &str) -> UaResult {
	// `setUA`: leading whitespace stripped, then 500 UTF-16 units.
	let ua = ua.trim_start_matches(crate::js::is_js_whitespace);
	let ua = crate::js::slice16(ua, UA_MAX_LENGTH).as_bytes();

	let device_type = DEVICE.iter().find_map(|(matchers, spec)| {
		matchers
			.iter()
			.find_map(|m| m.exec(ua))
			.map(|g| spec.resolve(&g))
	});
	UaResult {
		browser_name: map_name(ua, &BROWSER),
		os_name: map_name(ua, &OS),
		device_type: device_type.flatten(),
	}
}

#[cfg(test)]
mod tests {
	use super::*;

	/// Every table compiles.
	#[test]
	fn tables_compile() {
		assert!(!BROWSER.is_empty() && !OS.is_empty() && !DEVICE.is_empty());
	}

	/// Expected values produced by ua-parser-js 2.0.9 (`bun -e`).
	#[test]
	fn matches_ua_parser_js() {
		for (ua, browser, os, device) in CORPUS {
			let got = parse(ua);
			let device_got = match got.device_type {
				Some(DeviceType::Mobile) => "mobile",
				Some(DeviceType::Tablet) => "tablet",
				Some(DeviceType::Other) => "other",
				None => "",
			};
			assert_eq!(
				(
					got.browser_name.as_deref().unwrap_or(""),
					got.os_name.as_deref().unwrap_or(""),
					device_got
				),
				(*browser, *os, *device),
				"{ua}"
			);
		}
	}

	include!("ua_parser_corpus.rs");
}
