import { randomBytes } from "node:crypto";

/**
 * Client for the Dovecot mail store's doveadm HTTP API (apps/backend/dovecot).
 * Dovecot is the source of truth for mailbox contents.
 *
 * The API key can act on every mailbox, so callers must check that a mailbox
 * belongs to the caller's organization before passing its address, and only
 * build parameters from trusted values: never forward request input as a
 * parameter name, `allUsers`, `sourceUser` or a raw search query.
 */

export class DoveadmError extends Error {
	constructor(message: string) {
		super(message);
		this.name = "DoveadmError";
	}
}

export type DoveadmParams = Record<string, string | string[] | boolean>;

export type DoveadmClient = {
	/**
	 * Runs one command and returns its result rows. A missing user or folder
	 * (exit codes 67/68) is an empty result; anything else throws DoveadmError.
	 */
	call<T = Record<string, string>>(
		command: string,
		params: DoveadmParams,
	): Promise<T[]>;
	/**
	 * Stores a message in a folder and returns the GUID it was saved with.
	 * `flags` (e.g. \Seen) are set right after saving.
	 */
	save(
		user: string,
		folder: string,
		source: string,
		flags?: string[],
	): Promise<string>;
};

type Reply =
	| ["doveadmResponse", unknown, string]
	| ["error", { type?: string; exitCode?: number }, string];

export function createDoveadmClient(config: {
	url: string;
	apiKey: string;
	timeoutMs?: number;
}): DoveadmClient {
	const authorization = config.apiKey
		? `X-Dovecot-API ${Buffer.from(config.apiKey).toString("base64")}`
		: "";
	const endpoint = `${config.url.replace(/\/+$/, "")}/doveadm/v1`;

	async function call<T = Record<string, string>>(
		command: string,
		params: DoveadmParams,
	): Promise<T[]> {
		if (!authorization) throw new DoveadmError("doveadm API key is not set");
		let response: Response;
		try {
			response = await fetch(endpoint, {
				method: "POST",
				headers: {
					Authorization: authorization,
					"Content-Type": "application/json",
				},
				body: JSON.stringify([[command, params, "c"]]),
				signal: AbortSignal.timeout(config.timeoutMs ?? 15_000),
			});
		} catch (err) {
			throw new DoveadmError(
				`doveadm ${command} failed: ${err instanceof Error ? err.message : String(err)}`,
			);
		}
		if (!response.ok) {
			// Dovecot's reason (e.g. a JSON parse error); never mail content.
			const reason = (await response.text().catch(() => ""))
				.replace(/\s+/g, " ")
				.trim()
				.slice(0, 200);
			throw new DoveadmError(
				`doveadm ${command} returned HTTP ${response.status}${reason ? `: ${reason}` : ""}`,
			);
		}
		const [reply] = (await response.json()) as Reply[];
		if (!reply) throw new DoveadmError(`doveadm ${command}: empty response`);
		if (reply[0] === "error") {
			if (reply[1]?.exitCode === 67 || reply[1]?.exitCode === 68) return [];
			throw new DoveadmError(
				`doveadm ${command} failed: ${reply[1]?.type ?? "error"} (exit ${reply[1]?.exitCode ?? "?"})`,
			);
		}
		return Array.isArray(reply[1]) ? (reply[1] as T[]) : [];
	}

	async function save(
		user: string,
		folder: string,
		source: string,
		flags: string[] = [],
	): Promise<string> {
		const guid = randomBytes(16).toString("hex");
		await call("save", { user, mailbox: folder, guid, file: source });
		if (flags.length) {
			await call("flagsAdd", {
				user,
				flag: flags,
				query: ["mailbox", folder, "guid", guid],
			});
		}
		return guid;
	}

	return { call, save };
}
