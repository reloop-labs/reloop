import { connect, type TLSSocket } from "node:tls";

/**
 * Minimal IMAP client for one job: APPEND a message to a mailbox folder on
 * Dovecot's internal listener (port 1430, TLS, never published). The doveadm
 * HTTP API cannot take messages over 32 KiB, so saves go through IMAP.
 */

export type ImapAppendConfig = {
	host: string;
	port: number;
	/** Name the TLS certificate is checked against (the public IMAP host). */
	servername: string;
	/** Accept any certificate. Local development only (self-signed). */
	insecureTls?: boolean;
	timeoutMs?: number;
};

export class ImapAppendError extends Error {
	constructor(message: string) {
		super(message);
		this.name = "ImapAppendError";
	}
}

function quote(value: string): string {
	if (/[\r\n\0]/.test(value)) throw new ImapAppendError("invalid IMAP string");
	return `"${value.replace(/[\\"]/g, (c) => `\\${c}`)}"`;
}

/** Reads tagged/continuation responses off a socket, line by line. */
function responses(socket: TLSSocket) {
	let buffer = "";
	const waiters: Array<(line: string) => void> = [];
	const lines: string[] = [];
	socket.setEncoding("utf8");
	socket.on("data", (chunk: string) => {
		buffer += chunk;
		for (let i = buffer.indexOf("\r\n"); i !== -1; i = buffer.indexOf("\r\n")) {
			const line = buffer.slice(0, i);
			buffer = buffer.slice(i + 2);
			const waiter = waiters.shift();
			if (waiter) waiter(line);
			else lines.push(line);
		}
	});
	return (): Promise<string> =>
		new Promise((resolve) => {
			const line = lines.shift();
			if (line !== undefined) resolve(line);
			else waiters.push(resolve);
		});
}

/** Appends `source` to `folder` of `user`'s mailbox with `flags` set. */
export async function imapAppend(
	config: ImapAppendConfig,
	key: string,
	user: string,
	folder: string,
	source: string,
	flags: string[] = [],
): Promise<void> {
	const socket = connect({
		host: config.host,
		port: config.port,
		servername: config.servername,
		rejectUnauthorized: !config.insecureTls,
	});
	const timer = setTimeout(
		() => socket.destroy(new ImapAppendError("IMAP append timed out")),
		config.timeoutMs ?? 30_000,
	);
	const failed = new Promise<never>((_, reject) => {
		socket.once("error", (err) =>
			reject(new ImapAppendError(`IMAP connection failed: ${err.message}`)),
		);
		socket.once("close", () =>
			reject(new ImapAppendError("IMAP connection closed")),
		);
	});
	failed.catch(() => {});
	const next = responses(socket);

	/** Waits for the tagged reply to `tag`, skipping untagged lines. */
	const tagged = async (tag: string): Promise<void> => {
		for (;;) {
			const line = await Promise.race([next(), failed]);
			if (!line.startsWith(`${tag} `)) continue;
			if (line.startsWith(`${tag} OK`)) return;
			throw new ImapAppendError(`IMAP ${line.slice(tag.length + 1, 200)}`);
		}
	};

	try {
		const greeting = await Promise.race([next(), failed]);
		if (!greeting.startsWith("* OK")) {
			throw new ImapAppendError(
				`unexpected IMAP greeting: ${greeting.slice(0, 80)}`,
			);
		}
		socket.write(`a1 LOGIN ${quote(user)} ${quote(key)}\r\n`);
		await tagged("a1");

		// CRLF line endings, as IMAP requires; the literal length is in bytes.
		const body = Buffer.from(source.replace(/\r?\n/g, "\r\n"), "utf8");
		const flagList = flags
			.filter((f) => /^\\?[A-Za-z0-9$_]+$/.test(f))
			.join(" ");
		socket.write(
			`a2 APPEND ${quote(folder)} (${flagList}) {${body.length}}\r\n`,
		);
		for (;;) {
			const line = await Promise.race([next(), failed]);
			if (line.startsWith("+")) break;
			if (line.startsWith("a2 "))
				throw new ImapAppendError(`IMAP ${line.slice(3, 200)}`);
		}
		socket.write(body);
		socket.write("\r\n");
		await tagged("a2");
		socket.write("a3 LOGOUT\r\n");
	} finally {
		clearTimeout(timer);
		socket.end();
	}
}
