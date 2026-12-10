import axios from "axios";
import { parseAsString, useQueryState } from "nuqs";
import { useCallback, useLayoutEffect, useState } from "react";
import { toast } from "sonner";
import { useFinishOnboarding } from "../use-finish-onboarding";
import type { LanguageCode } from "./types";

const languageCodes: LanguageCode[] = ["nodejs", "python", "go", "php"];

/** Session-only flag: never stores the secret, only that one was shown. */
const API_KEY_ISSUED_FLAG = "reloop.onboarding.apiKeyIssued";

function readIssuedFlag() {
	if (typeof window === "undefined") return false;
	try {
		return sessionStorage.getItem(API_KEY_ISSUED_FLAG) === "1";
	} catch {
		return false;
	}
}

function markIssued() {
	try {
		sessionStorage.setItem(API_KEY_ISSUED_FLAG, "1");
	} catch {
		// Ignore quota / private-mode failures.
	}
}

function stripApiKeyFromUrl() {
	const url = new URL(window.location.href);
	if (!url.searchParams.has("apiKey")) return;
	url.searchParams.delete("apiKey");
	const qs = url.searchParams.toString();
	window.history.replaceState(
		null,
		"",
		`${url.pathname}${qs ? `?${qs}` : ""}${url.hash}`,
	);
}

function parseChoice(value: string): LanguageCode {
	// Legacy ?lang=ai URLs map to Node.js (AI is no longer a tab).
	if (value === "ai") return "nodejs";
	if (languageCodes.includes(value as LanguageCode))
		return value as LanguageCode;
	return "nodejs";
}

/** Survives step unmount, not a full reload. Never written to the URL. */
let inMemoryApiKey = "";

export function useGenerateApiKey() {
	const { finishOnboarding, isFinishing: finishing } = useFinishOnboarding();
	const [apiKey, setApiKeyState] = useState(inMemoryApiKey);
	const [mustRegenerate, setMustRegenerate] = useState(
		() => !inMemoryApiKey && readIssuedFlag(),
	);

	const setApiKey = (key: string) => {
		inMemoryApiKey = key;
		setApiKeyState(key);
	};
	const [choiceParam, setChoiceParam] = useQueryState(
		"lang",
		parseAsString.withDefault("nodejs"),
	);
	const [loading, setLoading] = useState(false);

	const choice = parseChoice(choiceParam);

	useLayoutEffect(() => {
		stripApiKeyFromUrl();
	}, []);

	const advanceStep = useCallback(async () => {
		await finishOnboarding();
	}, [finishOnboarding]);

	const generateKey = async () => {
		setLoading(true);
		try {
			const response = await axios.post(
				"/api/api-key/v1/",
				{ name: "Onboarding Key" },
				{ withCredentials: true },
			);
			setApiKey(response.data.key);
			markIssued();
			setMustRegenerate(false);
		} catch (error) {
			const errorMessage = axios.isAxiosError(error)
				? error.response?.data?.message || "Failed to generate API key"
				: "Failed to generate API key";
			toast.error(errorMessage);
		} finally {
			setLoading(false);
		}
	};

	const setChoice = useCallback(
		(next: LanguageCode) => {
			void setChoiceParam(next);
		},
		[setChoiceParam],
	);

	return {
		apiKey,
		mustRegenerate,
		loading,
		finishing,
		choice,
		setChoice,
		generateKey,
		advanceStep,
		finishOnboarding,
	};
}
