import { AxiosError, AxiosHeaders, type AxiosResponse } from "axios";
import { describe, expect, it } from "vitest";
import {
	stashCreatedWebhookSecret,
	takeCreatedWebhookSecret,
	WEBHOOK_ADMIN_ONLY_MESSAGE,
	webhookActionErrorMessage,
} from "./webhook-secret";

function axiosError(status: number, data: unknown): AxiosError {
	const config = { headers: new AxiosHeaders() };
	const response: AxiosResponse = {
		status,
		statusText: "",
		headers: {},
		config,
		data,
	};
	return new AxiosError("failed", "ERR", config, null, response);
}

describe("webhookActionErrorMessage", () => {
	it("explains 403 as owner/admin only", () => {
		expect(
			webhookActionErrorMessage(
				axiosError(403, { message: "Not allowed" }),
				"x",
			),
		).toBe(WEBHOOK_ADMIN_ONLY_MESSAGE);
	});

	it("uses the server message for other errors", () => {
		expect(
			webhookActionErrorMessage(
				axiosError(404, { message: "Webhook not found" }),
				"x",
			),
		).toBe("Webhook not found");
	});

	it("falls back for non-axios errors and missing messages", () => {
		expect(webhookActionErrorMessage(new Error("boom"), "fallback")).toBe(
			"fallback",
		);
		expect(webhookActionErrorMessage(axiosError(500, {}), "fallback")).toBe(
			"fallback",
		);
	});
});

describe("created secret hand-off", () => {
	it("returns the secret once", () => {
		stashCreatedWebhookSecret("wh_1", "whsec_abc");
		expect(takeCreatedWebhookSecret("wh_1")).toBe("whsec_abc");
		expect(takeCreatedWebhookSecret("wh_1")).toBeUndefined();
	});

	it("is keyed by webhook id", () => {
		stashCreatedWebhookSecret("wh_2", "whsec_def");
		expect(takeCreatedWebhookSecret("wh_3")).toBeUndefined();
		expect(takeCreatedWebhookSecret("wh_2")).toBe("whsec_def");
	});
});
