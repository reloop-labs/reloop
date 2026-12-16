"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { DetailError } from "@fe/console/components/kit/detail-error";
import { DetailLayout } from "@fe/console/components/kit/detail-layout";
import type { OverflowAction } from "@fe/console/components/kit/overflow-actions-menu";
import {
	type CommandAction,
	useRegisterCommandActions,
} from "@fe/console/components/shell/command-menu-context";
import { adminErrorMessage } from "@fe/console/lib/admin-api";
import { formatRecipients } from "@fe/console/lib/format";
import * as Button from "@reloop/ui/button";
import { Icon } from "@reloop/ui/icon";
import { Skeleton } from "@reloop/ui/skeleton";
import Link from "next/link";
import { useParams, useRouter } from "next/navigation";
import { type ReactElement, useMemo } from "react";
import { copyToClipboard } from "./clipboard";
import { ContentTabs } from "./components/content-tabs";
import { DeferralCallout } from "./components/deferral-callout";
import { DeliveryTimeline } from "./components/delivery-timeline";
import { EmailHeaderMeta } from "./components/email-header-meta";
import { EmailMetadata } from "./components/email-metadata";
import { EmailNotFound } from "./components/email-not-found";
import { ErrorCallout } from "./components/error-callout";
import { ResendButton } from "./components/resend-button";
import { useEmailDetail } from "./hooks/use-email-detail";
import { useResendEmail } from "./hooks/use-resend-email";

export default function EmailDetailPage(): ReactElement {
	const params = useParams<{ emailId: string }>();
	const emailId = params.emailId;
	const router = useRouter();
	const {
		email,
		isLoading,
		error,
		notFound,
		mutate,
		deferral,
		errorDiagnostic,
		insights,
	} = useEmailDetail(emailId);
	const { resendOpen, setResendOpen, resendEmail } = useResendEmail(emailId);

	const canResend =
		email?.status === "failed" && (email.attachments?.length ?? 0) === 0;

	const overflowActions = useMemo<OverflowAction[]>(() => {
		if (!email) return [];
		return [
			{
				id: "copy-message-id",
				label: "Copy Message ID",
				icon: "copy",
				onSelect: () => copyToClipboard(email.messageId, "Message ID"),
			},
			{
				id: "copy-recipient",
				label: "Copy recipient",
				icon: "copy",
				onSelect: () =>
					copyToClipboard(formatRecipients(email.toEmails), "Recipient"),
			},
			{
				id: "org-emails",
				label: "Emails from this org",
				icon: "mail",
				onSelect: () =>
					router.push(`/emails?organizationId=${email.organizationId}`),
			},
		];
	}, [email, router]);

	const commandActions = useMemo<CommandAction[]>(() => {
		if (!email) return [];
		const actions: CommandAction[] = [
			{
				id: "email-copy-id",
				label: "Copy email ID",
				icon: "copy",
				onSelect: () => copyToClipboard(email.id, "Email ID"),
			},
			{
				id: "email-org-hub",
				label: "Open org hub",
				icon: "layout-grid",
				onSelect: () => router.push(`/organizations/${email.organizationId}`),
			},
		];
		if (canResend) {
			actions.unshift({
				id: "email-resend",
				label: "Resend email",
				icon: "rotate-cw",
				onSelect: () => setResendOpen(true),
			});
		}
		return actions;
	}, [canResend, email, router, setResendOpen]);
	useRegisterCommandActions("email-detail", "Email", commandActions);

	if (error && !email && !isLoading) {
		if (notFound) return <EmailNotFound />;
		return (
			<DetailError
				backHref="/emails"
				backLabel="Emails"
				title="Couldn't load this email"
				description={adminErrorMessage(error)}
				onRetry={() => void mutate()}
			/>
		);
	}

	return (
		<DetailLayout
			backHref="/emails"
			backLabel="Emails"
			className="max-w-3xl"
			title={
				isLoading && !email ? (
					<Skeleton className="h-8 w-80 max-w-full rounded-lg" />
				) : (
					email?.subject || "(no subject)"
				)
			}
			meta={<EmailHeaderMeta email={email} isLoading={isLoading} />}
			actions={
				email ? (
					<>
						{email.status === "failed" ? (
							<ResendButton
								hasAttachments={(email.attachments?.length ?? 0) > 0}
								onClick={() => setResendOpen(true)}
							/>
						) : null}
						<Button.Root
							variant="neutral"
							mode="stroke"
							size="small"
							onClick={() => copyToClipboard(email.id, "Email ID")}
							className="gap-1.5 rounded-xl"
						>
							<Icon name="copy" className="h-4 w-4 text-text-sub-600" />
							Copy ID
						</Button.Root>
						<Button.Root
							asChild
							variant="neutral"
							mode="stroke"
							size="small"
							className="gap-1.5 rounded-xl"
						>
							<Link href={`/organizations/${email.organizationId}`}>
								Open org hub
							</Link>
						</Button.Root>
					</>
				) : null
			}
			overflowActions={overflowActions}
		>
			<div className="space-y-6 pb-8">
				<EmailMetadata email={email} isLoading={isLoading} />

				<section>
					<DeliveryTimeline email={email} isLoading={isLoading} />
				</section>

				{!isLoading && deferral ? (
					<DeferralCallout deferral={deferral} />
				) : null}

				{!isLoading && email?.errorMessage ? (
					<ErrorCallout
						errorMessage={email.errorMessage}
						errorDiagnostic={errorDiagnostic}
					/>
				) : null}

				<ContentTabs email={email} isLoading={isLoading} insights={insights} />
			</div>

			<ActionDrawer
				open={resendOpen && Boolean(email)}
				onClose={() => setResendOpen(false)}
				title="Resend this email?"
				description={
					email
						? `Sends a new copy to ${formatRecipients(email.toEmails)} as ${email.organizationName ?? "the organization"}. This failed log stays as it is.`
						: undefined
				}
				confirmLabel="Resend"
				onConfirm={resendEmail}
			/>
		</DetailLayout>
	);
}
