import { randomInt } from "node:crypto";
import { isSetupModeEnabled } from "./setup-mode";

/** Why a configured `DEFAULT_OTP` is being ignored. */
export type DefaultOtpIgnoredReason = "setup_mode_off" | "setup_complete";

export type DefaultOtpPolicyDeps = {
	defaultOtp: string | undefined;
	nodeEnv: string;
	setupMode: string | undefined;
	/** Server-side check: true once any user row exists. */
	hasAnyUser: () => Promise<boolean>;
	/**
	 * Called once, the first time a configured `DEFAULT_OTP` is found to be
	 * ignored. Receives the reason only, never the code.
	 */
	onIgnored?: (reason: DefaultOtpIgnoredReason) => void;
};

export type DefaultOtpPolicy = {
	/** Whether `DEFAULT_OTP` is set at all. */
	readonly configured: boolean;
	/**
	 * Re-reads server state and returns whether the fixed code is honoured.
	 * Call before any OTP is generated or verified.
	 */
	refresh: () => Promise<boolean>;
	/** Decision from the last refresh. False until a refresh has run. */
	isHonoured: () => boolean;
	/** The fixed code while honoured, otherwise a random six-digit code. */
	generateOtp: () => string;
	/** True when `otp` is the configured fixed code. */
	isDefaultOtp: (otp: string) => boolean;
	/** True when `otp` is the fixed code but the fixed code is not honoured. */
	isRejectedOtp: (otp: unknown) => boolean;
};

function randomOtp(): string {
	return randomInt(100_000, 1_000_000).toString();
}

/**
 * `DEFAULT_OTP` is a fixed sign-in code that skips the email. It is honoured
 * only in development, or on a self-host instance still in initial setup
 * (`SETUP_MODE=true` and no user row yet). The decision comes from the process
 * environment and the database only, never from the request.
 *
 * Once a user exists the policy latches closed for the life of the process, so
 * a later delete cannot reopen it. Codes issued while it was honoured are
 * refused at verification through `isRejectedOtp`.
 */
export function createDefaultOtpPolicy(
	deps: DefaultOtpPolicyDeps,
): DefaultOtpPolicy {
	const defaultOtp = deps.defaultOtp?.trim() || undefined;
	const development = deps.nodeEnv === "development";
	const setupMode = isSetupModeEnabled(deps.setupMode);

	let honoured = Boolean(defaultOtp) && development;
	let closed = !defaultOtp || development;
	let warned = false;

	function ignore(reason: DefaultOtpIgnoredReason): void {
		honoured = false;
		closed = true;
		if (warned) return;
		warned = true;
		deps.onIgnored?.(reason);
	}

	async function refresh(): Promise<boolean> {
		if (!defaultOtp) return false;
		if (development) return true;
		if (closed) return false;
		if (!setupMode) {
			ignore("setup_mode_off");
			return false;
		}

		let anyUser: boolean;
		try {
			anyUser = await deps.hasAnyUser();
		} catch {
			honoured = false;
			return false;
		}

		if (closed) return false;
		if (anyUser) {
			ignore("setup_complete");
			return false;
		}

		honoured = true;
		return true;
	}

	return {
		configured: Boolean(defaultOtp),
		refresh,
		isHonoured: () => honoured,
		generateOtp: () => {
			if (honoured && defaultOtp) return defaultOtp;
			let otp = randomOtp();
			while (otp === defaultOtp) otp = randomOtp();
			return otp;
		},
		isDefaultOtp: (otp) => Boolean(defaultOtp) && otp === defaultOtp,
		isRejectedOtp: (otp) =>
			Boolean(defaultOtp) && !honoured && otp === defaultOtp,
	};
}

export function defaultOtpIgnoredMessage(
	reason: DefaultOtpIgnoredReason,
): string {
	const why =
		reason === "setup_complete"
			? "initial setup is complete"
			: "SETUP_MODE is off";
	return `DEFAULT_OTP is set but ignored: ${why} and NODE_ENV is not development. Sign-in codes are random and sent by email. Remove DEFAULT_OTP from the auth environment.`;
}
