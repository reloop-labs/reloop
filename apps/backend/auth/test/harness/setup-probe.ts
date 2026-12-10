import { readFile } from "node:fs/promises";
import {
	requireUserAgentPlugin,
	secureHeadersPlugin,
} from "@reloop/auth/middleware";
import { seedRuntimeSignupLockFromEnvFile } from "@reloop/auth/setup/setup-mode";
import { BusEvent, bus } from "@reloop/bus";
import { Elysia } from "elysia";
import { auth } from "../../src/lib/auth";
import { setupRoutes } from "../../src/routes/setup/setup.route";

const ORIGIN = "http://localhost";
const DEFAULT_OTP = process.env.DEFAULT_OTP ?? "";

/**
 * Stand-in for NATS: records each OTP email the auth service asks for, so the
 * probe can tell whether a code was emailed and sign in with it.
 */
const otpEmails: { email: string; otp: string }[] = [];
bus.publish = (async (event: BusEvent, payload: unknown) => {
	if (event !== BusEvent.OTP_REQUESTED) return;
	const { email, otp } = payload as { email: string; otp: string };
	otpEmails.push({ email, otp });
}) as typeof bus.publish;

function lastEmailedOtp(email: string): string | undefined {
	return otpEmails.findLast((sent) => sent.email === email)?.otp;
}

const app = new Elysia({ prefix: "/api/auth" })
	.use(secureHeadersPlugin({ profile: "api" }))
	.use(requireUserAgentPlugin())
	.use(setupRoutes)
	.mount("/", auth.handler);

type Check = {
	status: number;
	body: unknown;
	setCookie: string[];
};

async function call(
	method: string,
	path: string,
	body?: unknown,
): Promise<Check> {
	const res = await app.handle(
		new Request(`${ORIGIN}${path}`, {
			method,
			headers: {
				"content-type": "application/json",
				origin: ORIGIN,
				"user-agent": "reloop-setup-probe/1.0",
			},
			body: body === undefined ? undefined : JSON.stringify(body),
		}),
	);

	const text = await res.text();
	let parsed: unknown = null;
	if (text) {
		try {
			parsed = JSON.parse(text);
		} catch {
			parsed = text;
		}
	}

	return {
		status: res.status,
		body: parsed,
		setCookie: res.headers.getSetCookie(),
	};
}

const STATUS_PATH = "/api/auth/v1/setup/status";
const COMPLETE_PATH = "/api/auth/v1/setup/complete";

const account = {
	name: "Probe Admin",
	email: "admin@probe.test",
	password: "password12345",
	disableSignup: true,
	organizationName: "Probe Org",
	appName: "Probe Corp",
};

const keyFile = process.env.ADMIN_SETUP_KEY_FILE as string;
const envFile = process.env.RELOOP_ENV_FILE as string;

const checks: Record<string, Check> = {};
const facts: Record<string, boolean> = {};
let files: { key: string; env: string } | null = null;

const PASSWORD_SIGN_UP = "/api/auth/v1/sign-up/email";

async function passwordSignUpVariants(email: string): Promise<void> {
	const body = { name: "Stranger", email, password: "password12345" };
	checks.publicSignUpTrailingSlash = await call(
		"POST",
		`${PASSWORD_SIGN_UP}/`,
		body,
	);
	checks.publicSignUpQuery = await call(
		"POST",
		`${PASSWORD_SIGN_UP}?x=1`,
		body,
	);
	checks.publicSignUpUpperCase = await call(
		"POST",
		"/api/auth/v1/SIGN-UP/EMAIL",
		body,
	);
	checks.publicSignUpEncoded = await call(
		"POST",
		"/api/auth/v1/sign-up%2Femail",
		body,
	);
}

async function sendOtp(email: string): Promise<Check> {
	return await call("POST", "/api/auth/v1/email-otp/send-verification-otp", {
		email,
		type: "sign-in",
	});
}

async function signInOtp(email: string, otp: string): Promise<Check> {
	return await call("POST", "/api/auth/v1/sign-in/email-otp", { email, otp });
}

/** Email-code sign-up for a new address, using the code that was emailed. */
async function otpSignUp(email: string): Promise<Check> {
	await sendOtp(email);
	return await signInOtp(email, lastEmailedOtp(email) ?? "");
}

if (process.env.PROBE_CASE === "off") {
	checks.status = await call("GET", STATUS_PATH);
	checks.complete = await call("POST", COMPLETE_PATH, {
		...account,
		adminKey: "any-key",
	});
	checks.completeInvalidBody = await call("POST", COMPLETE_PATH, {});
} else if (process.env.PROBE_CASE === "restart") {
	await seedRuntimeSignupLockFromEnvFile(envFile);

	checks.otpSignUpAfterRestart = await otpSignUp("late-otp@probe.test");
	checks.publicSignUpAfterRestart = await call("POST", PASSWORD_SIGN_UP, {
		name: "Late Stranger",
		email: "late-stranger@probe.test",
		password: "password12345",
	});
} else if (process.env.PROBE_CASE === "otp") {
	// Fresh instance in setup mode, NODE_ENV is not development.
	checks.firstOtpSend = await sendOtp("first@probe.test");
	facts.firstOtpEmailed = lastEmailedOtp("first@probe.test") !== undefined;
	checks.firstOtpSignIn = await signInOtp("first@probe.test", DEFAULT_OTP);

	// The first account exists, so setup is over and the fixed code is not.
	checks.secondOtpSend = await sendOtp("second@probe.test");
	const emailed = lastEmailedOtp("second@probe.test");
	facts.secondOtpEmailed = emailed !== undefined;
	facts.secondOtpIsDefault = emailed === DEFAULT_OTP;
	facts.secondOtpIsSixDigits = /^\d{6}$/.test(emailed ?? "");
	checks.secondDefaultSignIn = await signInOtp(
		"second@probe.test",
		DEFAULT_OTP,
	);
	checks.secondEmailedSignIn = await signInOtp(
		"second@probe.test",
		emailed ?? "",
	);
} else {
	const adminKey = (await readFile(keyFile, "utf8")).trim();

	checks.publicSignUpBefore = await call("POST", PASSWORD_SIGN_UP, {
		name: "Early Stranger",
		email: "early-stranger@probe.test",
		password: "password12345",
	});
	await passwordSignUpVariants("variant-stranger@probe.test");

	// A fixed code issued for the admin's address while setup is open must not
	// work once setup has created that account.
	checks.adminOtpDuringSetup = await sendOtp(account.email);
	facts.adminOtpDuringSetupEmailed =
		lastEmailedOtp(account.email) !== undefined;

	checks.betterAuthOk = await call("GET", "/api/auth/v1/ok");
	checks.status = await call("GET", STATUS_PATH);
	checks.completeInvalidBody = await call("POST", COMPLETE_PATH, {});
	checks.completeWrongKey = await call("POST", COMPLETE_PATH, {
		...account,
		adminKey: "wrong-setup-key",
	});
	checks.completeUnsafeAppName = await call("POST", COMPLETE_PATH, {
		...account,
		adminKey,
		appName: "Probe Corp\nDISABLE_SIGNUP=false",
	});
	checks.completeOverlongAppName = await call("POST", COMPLETE_PATH, {
		...account,
		adminKey,
		appName: "P".repeat(200),
	});
	checks.complete = await call("POST", COMPLETE_PATH, { ...account, adminKey });
	checks.statusAfter = await call("GET", STATUS_PATH);
	checks.completeAgain = await call("POST", COMPLETE_PATH, {
		...account,
		adminKey,
	});
	checks.adminStaleDefaultOtp = await signInOtp(account.email, DEFAULT_OTP);
	checks.otpSignUpAfter = await otpSignUp("stranger-otp@probe.test");
	checks.publicSignUpAfter = await call("POST", PASSWORD_SIGN_UP, {
		name: "Stranger",
		email: "stranger@probe.test",
		password: "password12345",
	});

	files = {
		key: await readFile(keyFile, "utf8"),
		env: await readFile(envFile, "utf8"),
	};
}

console.log(JSON.stringify({ checks, facts, files }));
process.exit(0);
