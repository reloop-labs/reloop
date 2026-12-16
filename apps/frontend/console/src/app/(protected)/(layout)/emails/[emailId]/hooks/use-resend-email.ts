import { adminErrorMessage } from "@fe/console/lib/admin-api";
import axios from "axios";
import { useRouter } from "next/navigation";
import { useState } from "react";
import { toast } from "sonner";

export type UseResendEmailResult = {
	resendOpen: boolean;
	setResendOpen: (open: boolean) => void;
	resendEmail: () => Promise<void>;
};

export function useResendEmail(emailId: string): UseResendEmailResult {
	const [resendOpen, setResendOpen] = useState(false);
	const router = useRouter();

	const resendEmail = async () => {
		try {
			const { data } = await axios.post<{ id: string }>(
				`/api/mail/v1/admin/resend/${emailId}`,
				undefined,
				{ withCredentials: true },
			);
			setResendOpen(false);
			toast.success("Email resent", {
				action: {
					label: "View",
					onClick: () => router.push(`/emails/${data.id}`),
				},
			});
		} catch (error) {
			toast.error(adminErrorMessage(error));
			throw error;
		}
	};

	return { resendOpen, setResendOpen, resendEmail };
}
