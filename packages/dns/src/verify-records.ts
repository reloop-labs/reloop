import {
	resolveCnameAuthoritative,
	resolveMxAuthoritative,
	resolveTxtAuthoritative,
} from "./authoritative";
import { isLocal } from "./is-local";
import { resolver } from "./resolver";

export type DnsCheckOutcome = "match" | "mismatch" | "lookup_failed";

export type TxtLookup = (name: string) => Promise<string[][]>;
export type MxLookup = (
	name: string,
) => Promise<{ exchange: string; priority: number }[]>;
export type CnameLookup = (name: string) => Promise<string[]>;
export type AddressLookup = (name: string) => Promise<string[]>;

const MISSING_CODES = new Set(["ENOTFOUND", "ENODATA", "ENONAME"]);

export function classifyDnsError(error: unknown): "mismatch" | "lookup_failed" {
	const code =
		typeof error === "object" && error !== null && "code" in error
			? String((error as { code?: unknown }).code ?? "")
			: "";
	if (MISSING_CODES.has(code)) return "mismatch";
	return "lookup_failed";
}

function withTimeout<T>(promise: Promise<T>, ms: number): Promise<T> {
	return new Promise((resolve, reject) => {
		const timer = setTimeout(() => {
			reject(
				Object.assign(new Error("DNS query timeout"), { code: "ETIMEOUT" }),
			);
		}, ms);
		promise.then(
			(value) => {
				clearTimeout(timer);
				resolve(value);
			},
			(error: unknown) => {
				clearTimeout(timer);
				reject(error);
			},
		);
	});
}

async function defaultTxt(name: string): Promise<string[][]> {
	return withTimeout(resolver.resolveTxt(name), 5_000);
}

async function defaultMx(
	name: string,
): Promise<{ exchange: string; priority: number }[]> {
	return withTimeout(resolver.resolveMx(name), 5_000);
}

async function defaultCname(name: string): Promise<string[]> {
	return withTimeout(resolver.resolveCname(name), 5_000);
}

async function authoritativeTxt(name: string): Promise<string[][]> {
	return withTimeout(resolveTxtAuthoritative(name), 5_000);
}

async function authoritativeMx(
	name: string,
): Promise<{ exchange: string; priority: number }[]> {
	return withTimeout(resolveMxAuthoritative(name), 5_000);
}

async function authoritativeCname(name: string): Promise<string[]> {
	return withTimeout(resolveCnameAuthoritative(name), 5_000);
}

async function defaultAddresses(name: string): Promise<string[]> {
	const [v4, v6] = await Promise.all([
		withTimeout(resolver.resolve4(name), 2_500).catch(() => [] as string[]),
		withTimeout(resolver.resolve6(name), 2_500).catch(() => [] as string[]),
	]);
	return [...v4, ...v6];
}

/** Match wins; lookup_failed only when every source failed to answer. */
export function combineOutcomes(outcomes: DnsCheckOutcome[]): DnsCheckOutcome {
	if (outcomes.includes("match")) return "match";
	if (outcomes.length > 0 && outcomes.every((o) => o === "lookup_failed")) {
		return "lookup_failed";
	}
	return "mismatch";
}

/**
 * Run one check per lookup source and resolve on the first match, so a
 * fresh authoritative answer never waits on a slow public resolver.
 * Sources are judged separately: merging them could pair a stale cached
 * SPF with the new one and fail the duplicate check.
 */
function firstMatch(
	runs: Promise<DnsCheckOutcome>[],
): Promise<DnsCheckOutcome> {
	return new Promise((resolve) => {
		const outcomes: DnsCheckOutcome[] = [];
		for (const run of runs) {
			run.then((outcome) => {
				if (outcome === "match") resolve("match");
				outcomes.push(outcome);
				if (outcomes.length === runs.length) {
					resolve(combineOutcomes(outcomes));
				}
			});
		}
	});
}

/** A caller-supplied lookup (tests) is used alone; otherwise zone NS + public. */
function txtSources(custom?: TxtLookup): TxtLookup[] {
	return custom ? [custom] : [authoritativeTxt, defaultTxt];
}

function mxSources(custom?: MxLookup): MxLookup[] {
	return custom ? [custom] : [authoritativeMx, defaultMx];
}

export function countSpfRecords(flattenedRecords: string[]): number {
	return flattenedRecords.filter((record) =>
		record.trim().toLowerCase().startsWith("v=spf1"),
	).length;
}

export function duplicateSpfReason(count: number): string {
	return (
		`Your domain publishes ${count} SPF records, but only one SPF record is allowed. ` +
		"Merge them into a single TXT record at your DNS provider, wait for propagation, then retry verification."
	);
}

/**
 * An `include:` of `name` itself is skipped: the host domain's own record is
 * what that include resolves to, so it publishes its IPs directly and a
 * self-include would loop.
 */
export function spfRecordMatches(
	flattenedRecords: string[],
	expectedValue: string,
	name?: string,
): boolean {
	const ownInclude = name
		? `include:${name.replace(/\.$/, "").toLowerCase()}`
		: undefined;
	const requiredIncludes = expectedValue
		.trim()
		.split(/\s+/)
		.filter((part) => part.startsWith("include:"))
		.filter((part) => part.replace(/\.$/, "").toLowerCase() !== ownInclude);

	// RFC 7208 §3.1: a domain MUST NOT publish more than one v=spf1 record.
	// Receivers (e.g. Orange OFR003_398) return PermError on duplicates,
	// so a second SPF record must fail verification even if one matches.
	const spfRecords = flattenedRecords.filter((record) =>
		record.trim().toLowerCase().startsWith("v=spf1"),
	);
	if (spfRecords.length !== 1) return false;

	return spfRecords.some((record) => {
		const normalizedRecord = record.trim().replace(/\s+/g, " ");
		return requiredIncludes.every((inc) => normalizedRecord.includes(inc));
	});
}

export function dkimRecordMatches(
	combinedRecord: string,
	expectedValue: string,
): boolean {
	const expectedPublicKeyMatch = expectedValue.match(/p=([^;]+)/);
	if (!expectedPublicKeyMatch?.[1]) {
		return combinedRecord.includes(expectedValue.trim());
	}
	const expectedPublicKey = expectedPublicKeyMatch[1].trim();
	const actualPublicKeyMatch = combinedRecord.match(/p=([^;]+)/);
	if (!actualPublicKeyMatch?.[1]) return false;
	return actualPublicKeyMatch[1].trim() === expectedPublicKey;
}

export function dmarcRecordMatches(
	combinedRecord: string,
	expectedValue: string,
): boolean {
	const normalizedRecord = combinedRecord.replace(/\s+/g, " ").trim();
	const normalizedValue = expectedValue.replace(/\s+/g, " ").trim();
	const expectedTags = normalizedValue.split(";").map((tag) => tag.trim());
	const actualTags = normalizedRecord.split(";").map((tag) => tag.trim());

	return expectedTags.every((expectedTag) => {
		if (!expectedTag) return true;
		return actualTags.some(
			(actualTag) =>
				actualTag.toLowerCase() === expectedTag.toLowerCase() ||
				actualTag
					.toLowerCase()
					.startsWith(`${expectedTag.toLowerCase().split("=")[0]}=`),
		);
	});
}

/** Normalize stored FQDN / name for DNS lookup (apex may be stored as `@`). */
export function normalizeMxLookupName(name: string): string {
	const trimmed = name.trim().replace(/\.$/, "");
	if (trimmed === "@" || trimmed === "") return trimmed;
	if (trimmed.startsWith("@.")) return trimmed.slice(2);
	return trimmed;
}

export function mxRecordMatches(
	records: { exchange: string; priority: number }[],
	expectedValue: string,
	priority: number,
): boolean {
	const expected = expectedValue.toLowerCase().replace(/\.$/, "");
	const expectedPriority = Number(priority);
	return records.some((mx) => {
		const exchange = mx.exchange.toLowerCase().replace(/\.$/, "");
		return exchange === expected && Number(mx.priority) === expectedPriority;
	});
}

export async function checkSpfRecord(
	name: string,
	value: string,
	resolveTxt?: TxtLookup,
): Promise<DnsCheckOutcome> {
	if (isLocal(name)) return "match";
	return firstMatch(
		txtSources(resolveTxt).map(async (lookup) => {
			try {
				const records = await lookup(name);
				return spfRecordMatches(records.flat(), value, name)
					? "match"
					: "mismatch";
			} catch (error) {
				console.error(`Error verifying SPF record for ${name}:`, error);
				return classifyDnsError(error);
			}
		}),
	);
}

export async function checkDkimRecord(
	name: string,
	value: string,
	resolveTxt?: TxtLookup,
): Promise<DnsCheckOutcome> {
	if (isLocal(name)) return "match";
	return firstMatch(
		txtSources(resolveTxt).map(async (lookup) => {
			try {
				const records = await lookup(name);
				const combinedRecord = records.flat().join("");
				return dkimRecordMatches(combinedRecord, value) ? "match" : "mismatch";
			} catch (error) {
				console.error(`Error verifying DKIM record for ${name}:`, error);
				return classifyDnsError(error);
			}
		}),
	);
}

export async function checkDmarcRecord(
	name: string,
	value: string,
	resolveTxt?: TxtLookup,
): Promise<DnsCheckOutcome> {
	if (isLocal(name)) return "match";
	return firstMatch(
		txtSources(resolveTxt).map(async (lookup) => {
			try {
				const records = await lookup(name);
				const combinedRecord = records.flat().join("");
				return dmarcRecordMatches(combinedRecord, value) ? "match" : "mismatch";
			} catch (error) {
				console.error(`Error verifying DMARC record for ${name}:`, error);
				return classifyDnsError(error);
			}
		}),
	);
}

export async function checkMxRecord(
	name: string,
	value: string,
	priority: number,
	resolveMx?: MxLookup,
): Promise<DnsCheckOutcome> {
	const lookupName = normalizeMxLookupName(name);
	if (!lookupName || lookupName === "@") {
		console.error(`Invalid MX lookup name: ${name}`);
		return "mismatch";
	}
	if (isLocal(lookupName)) return "match";
	return firstMatch(
		mxSources(resolveMx).map(async (lookup) => {
			try {
				const records = await lookup(lookupName);
				return mxRecordMatches(records, value, priority) ? "match" : "mismatch";
			} catch (error) {
				console.error(`Error verifying MX record for ${lookupName}:`, error);
				return classifyDnsError(error);
			}
		}),
	);
}

export async function checkCnameRecord(
	name: string,
	value: string,
	lookups: {
		resolveCname?: CnameLookup;
		resolveAddresses?: AddressLookup;
	} = {},
): Promise<DnsCheckOutcome> {
	if (isLocal(name)) return "match";

	const resolveAddresses = lookups.resolveAddresses ?? defaultAddresses;
	const cnameSources = lookups.resolveCname
		? [lookups.resolveCname]
		: [authoritativeCname, defaultCname];
	return firstMatch(
		cnameSources.map((resolveCname) =>
			checkCnameWith(name, value, resolveCname, resolveAddresses),
		),
	);
}

async function checkCnameWith(
	name: string,
	value: string,
	resolveCname: CnameLookup,
	resolveAddresses: AddressLookup,
): Promise<DnsCheckOutcome> {
	const expected = value.toLowerCase().replace(/\.$/, "");
	const cleanName = name.toLowerCase().replace(/\.$/, "");

	let directFailedLookup = false;
	try {
		let currentName = cleanName;
		const visited = new Set<string>();
		while (true) {
			const currentCleanName = currentName.toLowerCase().replace(/\.$/, "");
			if (visited.has(currentCleanName)) break;
			visited.add(currentCleanName);

			const records = await resolveCname(currentCleanName);
			if (!records || records.length === 0) break;

			let nextName: string | null = null;
			for (const cname of records) {
				const actual = cname.toLowerCase().replace(/\.$/, "");
				if (actual === expected) return "match";
				nextName = cname;
			}
			if (!nextName) break;
			currentName = nextName;
		}
	} catch (error) {
		directFailedLookup = classifyDnsError(error) === "lookup_failed";
		console.warn(
			`Direct CNAME resolution failed or not matched for ${name}:`,
			error,
		);
	}

	let addressLookupFailed = false;
	try {
		const [nameIps, valueIps] = await Promise.all([
			resolveAddresses(cleanName),
			resolveAddresses(expected),
		]);
		if (
			nameIps.length > 0 &&
			valueIps.length > 0 &&
			nameIps.some((ip) => valueIps.includes(ip))
		) {
			return "match";
		}
		if (nameIps.length === 0 && valueIps.length === 0) {
			addressLookupFailed = true;
		}
	} catch (error) {
		addressLookupFailed = classifyDnsError(error) === "lookup_failed";
		console.error(`Error during IP fallback verification for ${name}:`, error);
	}

	if (directFailedLookup && addressLookupFailed) return "lookup_failed";
	return "mismatch";
}

/** Ownership TXT matches when any TXT value at the name equals the token exactly. */
export function ownershipRecordMatches(
	records: string[][],
	expectedValue: string,
): boolean {
	const expected = expectedValue.trim();
	return records.some((chunks) => chunks.join("").trim() === expected);
}

export async function checkOwnershipRecord(
	name: string,
	value: string,
	resolveTxt?: TxtLookup,
): Promise<DnsCheckOutcome> {
	if (isLocal(name)) return "match";
	return firstMatch(
		txtSources(resolveTxt).map(async (lookup) => {
			try {
				const records = await lookup(name);
				return ownershipRecordMatches(records, value) ? "match" : "mismatch";
			} catch (error) {
				console.error(`Error verifying ownership record for ${name}:`, error);
				return classifyDnsError(error);
			}
		}),
	);
}

export async function verifyOwnershipRecord(
	name: string,
	value: string,
): Promise<boolean> {
	return (await checkOwnershipRecord(name, value)) === "match";
}

export async function verifySpfRecord(
	name: string,
	value: string,
): Promise<boolean> {
	return (await checkSpfRecord(name, value)) === "match";
}

export async function verifyDkimRecord(
	name: string,
	value: string,
): Promise<boolean> {
	return (await checkDkimRecord(name, value)) === "match";
}

export async function verifyDmarcRecord(
	name: string,
	value: string,
): Promise<boolean> {
	return (await checkDmarcRecord(name, value)) === "match";
}

export async function verifyMxRecord(
	name: string,
	value: string,
	priority: number,
): Promise<boolean> {
	return (await checkMxRecord(name, value, priority)) === "match";
}

export async function verifyCnameRecord(
	name: string,
	value: string,
): Promise<boolean> {
	return (await checkCnameRecord(name, value)) === "match";
}
