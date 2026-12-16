import { adminGet } from "@fe/console/lib/admin-api";
import axios from "axios";
import { useMemo } from "react";
import useSWR from "swr";
import { classifyError } from "../classify-error";
import { findDeferral } from "../deferral";
import { buildInsights } from "../insights";
import type {
	Deferral,
	EmailDetailData,
	ErrorDiagnostic,
	Insight,
} from "../types";

export type UseEmailDetailResult = {
	email: EmailDetailData | undefined;
	isLoading: boolean;
	error: unknown;
	/** True when the API answered 404 (deleted or unknown ID). */
	notFound: boolean;
	mutate: () => Promise<EmailDetailData | undefined>;
	deferral: Deferral | null;
	errorDiagnostic: ErrorDiagnostic | null;
	insights: Insight[];
};

export function useEmailDetail(emailId: string): UseEmailDetailResult {
	const {
		data: email,
		isLoading,
		error,
		mutate,
	} = useSWR<EmailDetailData>(emailId ? `/emails/${emailId}` : null, () =>
		adminGet<EmailDetailData>(`/emails/${emailId}`),
	);

	const deferral = useMemo(
		() => findDeferral(email?.status, email?.errorMessage, email?.events),
		[email?.status, email?.errorMessage, email?.events],
	);

	const errorDiagnostic = useMemo(() => {
		if (!email?.errorMessage) return null;
		return classifyError(email.errorMessage);
	}, [email?.errorMessage]);

	const insights = useMemo(() => buildInsights(email), [email]);

	const notFound = axios.isAxiosError(error) && error.response?.status === 404;

	return {
		email,
		isLoading,
		error,
		notFound,
		mutate: () => mutate(),
		deferral,
		errorDiagnostic,
		insights,
	};
}
