import { bus } from "@reloop/bus";
import { emailConfig } from "@reloop/email/email.config";
import { initSubscribers } from "@reloop/email/subscribers";
import {
	describeEmailTransport,
	resolveEmailTransport,
} from "@reloop/email/utils/email-transport";
import { startWithRetry } from "@reloop/email/utils/readiness";
import { log } from "evlog";

function reportEmailTransport() {
	try {
		log.info(
			"server",
			`System email transport: ${describeEmailTransport(
				resolveEmailTransport(emailConfig),
			)}`,
		);
	} catch (e) {
		log.error({
			error: e instanceof Error ? e.message : String(e),
			message: "System email is not deliverable",
		});
	}
	if (emailConfig.EMAIL_INSECURE_SKIP_TLS_VERIFY) {
		log.warn({
			message:
				"EMAIL_INSECURE_SKIP_TLS_VERIFY is on: system-mail TLS certificates are NOT verified (development only)",
		});
	}
}

async function connectAndSubscribe(): Promise<void> {
	await bus.connect(emailConfig.NATS_URL);
	log.info("server", "NATS connected");
	await initSubscribers();
}

/**
 * Not awaited by the server: the HTTP side comes up immediately so /health
 * can report not-ready while the bus retries in the background.
 */
export const loader = async (): Promise<void> => {
	reportEmailTransport();
	void startWithRetry(connectAndSubscribe);
};
