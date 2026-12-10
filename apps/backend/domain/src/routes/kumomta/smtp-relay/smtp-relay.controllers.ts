import { decryptSecretStrict } from "@reloop/db";
import { db } from "@reloop/db/client";
import { smtpProvider } from "@reloop/db/schema";
import { SmtpProviderErrors } from "@reloop/domain/error/domain.error-response";
import { resolveSmtpHost } from "@reloop/domain/lib/smtp-provider";
import { eq } from "drizzle-orm";

export async function getSmtpRelayController(providerId: string) {
	const provider = await db.query.smtpProvider.findFirst({
		where: eq(smtpProvider.id, providerId),
	});
	if (!provider) throw SmtpProviderErrors.notFound(providerId);

	// Re-vet on every (cached) lookup so DNS changes can't retarget the relay
	// at internal hosts; KumoMTA connects to `addr`, not the name.
	const target = await resolveSmtpHost(provider.host);

	let password: string | null = null;
	if (provider.passwordEnc) {
		try {
			password = decryptSecretStrict(provider.passwordEnc);
		} catch {
			throw SmtpProviderErrors.encryptionUnavailable();
		}
	}

	return {
		host: provider.host,
		addr: target.family === 6 ? `[${target.pinnedIp}]` : target.pinnedIp,
		port: provider.port,
		security: provider.security,
		username: provider.username,
		password,
	};
}
