import {
	matchDisposable,
	parseInput,
	warmCatalogue,
} from "@reloop/email-validation";
import { log } from "evlog";

/** Shown inline on the login page when the address is a throwaway inbox. */
export const DISPOSABLE_EMAIL_MESSAGE =
	"Disposable email addresses aren't supported. Please use your work or personal email.";

let catalogueChecked = false;

/**
 * True when the address is on a disposable/temporary inbox domain. Matches on
 * the parsed domain alone, so a malformed local part can't dodge the check.
 * The catalogue loads lazily on first call; an empty catalogue (data files
 * missing from the image) is logged loudly because the check then fails open.
 */
export function isDisposableEmail(email: string | null | undefined): boolean {
	if (!email) return false;
	if (!catalogueChecked) {
		catalogueChecked = true;
		if (warmCatalogue().domains === 0) {
			log.error({
				message:
					"Disposable email catalogue is empty; signup/login disposable check is disabled",
			});
		}
	}
	const parsed = parseInput(email);
	if (!parsed.ok) return false;
	return matchDisposable(parsed.domain).match !== null;
}
