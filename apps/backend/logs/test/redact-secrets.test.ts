import { describe, expect, test } from "bun:test";
import { REDACTED, redactSecrets } from "@reloop/logs/utils/redact-secrets";

const KEY = "rl_prod_AbCdEfGhIjKlMnOpQrStUvWxYz0";

describe("redactSecrets", () => {
	test("removes API keys anywhere in nested metadata", () => {
		const out = redactSecrets({
			id: "api_key_123",
			key: KEY,
			nested: { list: [KEY, "ok"], note: `use ${KEY} here` },
			count: 3,
			enabled: true,
			missing: null,
		});
		expect(out).toEqual({
			id: "api_key_123",
			key: REDACTED,
			nested: { list: [REDACTED, "ok"], note: `use ${REDACTED} here` },
			count: 3,
			enabled: true,
			missing: null,
		});
		expect(JSON.stringify(out)).not.toContain(KEY);
	});

	test("leaves ordinary values alone", () => {
		const meta = {
			name: "Production",
			start: "rl_prod_AbCdEfG",
			ids: ["api_key_1"],
		};
		expect(redactSecrets(meta)).toEqual(meta);
	});
});
