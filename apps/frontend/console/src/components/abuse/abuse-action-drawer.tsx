"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import {
	DEFAULT_RESTRICTION_MESSAGE,
	RESTRICTION_MESSAGE_MAX,
	RESTRICTION_REASON_MAX,
} from "@fe/console/lib/abuse";
import { adminErrorMessage, adminPost } from "@fe/console/lib/admin-api";
import { cn } from "@reloop/ui/cn";
import * as Input from "@reloop/ui/input";
import {
	type ReactElement,
	type ReactNode,
	useCallback,
	useEffect,
	useState,
} from "react";
import { toast } from "sonner";
import { useSWRConfig } from "swr";

export type AbuseActionKind = "restrict" | "lift" | "ban";

export type AbuseActionTarget = {
	kind: AbuseActionKind;
	organizationId: string;
	name: string;
	/** Typed to confirm a ban; falls back to the name. */
	slug?: string | null;
};

const TEXTAREA =
	"block w-full resize-none rounded-xl border border-stroke-soft-200 bg-bg-white-0 p-3 text-[13px] text-text-strong-950 outline-none transition placeholder:text-text-soft-400 focus:border-text-strong-950 focus:ring-1 focus:ring-text-strong-950 dark:border-stroke-soft-100/40 dark:bg-black dark:focus:border-white dark:focus:ring-white";

function Field({
	label,
	hint,
	count,
	children,
}: {
	label: string;
	hint?: ReactNode;
	/** "n/max" counter under the field. */
	count?: { value: number; max: number };
	children: ReactNode;
}): ReactElement {
	return (
		// biome-ignore lint/a11y/noLabelWithoutControl: the control is passed as children
		<label className="block space-y-1.5">
			<span className="font-medium text-[12px] text-text-strong-950">
				{label}
			</span>
			{hint ? (
				<span className="block text-[11px] text-text-sub-600">{hint}</span>
			) : null}
			{children}
			{count ? (
				<span
					className={cn(
						"block text-right text-[11px] tabular-nums",
						count.value > count.max ? "text-error-base" : "text-text-soft-400",
					)}
				>
					{count.value}/{count.max}
				</span>
			) : null}
		</label>
	);
}

function Note({
	tone = "neutral",
	children,
}: {
	tone?: "neutral" | "error";
	children: ReactNode;
}): ReactElement {
	return (
		<p
			className={cn(
				"rounded-xl px-3 py-2.5 text-[12px] leading-relaxed",
				tone === "error"
					? "bg-error-base/[0.08] text-error-base"
					: "bg-bg-weak-50 text-text-sub-600 dark:bg-white/[0.04]",
			)}
		>
			{children}
		</p>
	);
}

function fail(message: string): never {
	toast.error(message);
	throw new Error(message);
}

/** Runs an admin call; on failure toasts the API message and rethrows (keeps the drawer open). */
async function report<T>(call: () => Promise<T>): Promise<T> {
	try {
		return await call();
	} catch (error) {
		toast.error(adminErrorMessage(error));
		throw error;
	}
}

/**
 * Revalidates everything an abuse action can change: the queue (all
 * variants), the org's event list, the org hub and the support context.
 */
export function useRevalidateAbuse(): (organizationId: string) => void {
	const { mutate } = useSWRConfig();
	return useCallback(
		(organizationId: string) => {
			void mutate(
				(key) =>
					(Array.isArray(key) &&
						(key[0] === "/abuse/queue" || key[0] === "/abuse/events")) ||
					key === `/organizations/${organizationId}`,
			);
		},
		[mutate],
	);
}

/**
 * Restrict / lift / ban drawer shared by the abuse queue, the org hub and
 * the support context panel. Keep `target` set while closing so the drawer
 * can animate out; fields reset each time it opens.
 */
export function AbuseActionDrawer({
	target,
	open,
	onClose,
	onDone,
}: {
	target: AbuseActionTarget | null;
	open: boolean;
	onClose: () => void;
	/** Called after the action succeeds (caches are already revalidated). */
	onDone?: () => void;
}): ReactElement | null {
	const revalidate = useRevalidateAbuse();
	const [message, setMessage] = useState(DEFAULT_RESTRICTION_MESSAGE);
	const [reason, setReason] = useState("");
	const [confirmText, setConfirmText] = useState("");

	useEffect(() => {
		if (!open) return;
		setMessage(DEFAULT_RESTRICTION_MESSAGE);
		setReason("");
		setConfirmText("");
	}, [open]);

	if (!target) return null;

	const id = encodeURIComponent(target.organizationId);
	const finish = (text: string): void => {
		toast.success(text);
		revalidate(target.organizationId);
		onClose();
		onDone?.();
	};

	if (target.kind === "restrict") {
		return (
			<ActionDrawer
				open={open}
				onClose={onClose}
				title={`Restrict ${target.name}?`}
				description="Pauses all sending (API and SMTP) and shows the customer the message below in their dashboard and by email. Members keep dashboard access so they can reply to support. Audit-logged."
				confirmLabel="Restrict sending"
				destructive
				onConfirm={async () => {
					const m = message.trim();
					const r = reason.trim();
					if (!m) fail("Enter the message the customer will see");
					if (m.length > RESTRICTION_MESSAGE_MAX)
						fail(`Message is over ${RESTRICTION_MESSAGE_MAX} characters`);
					if (!r) fail("Enter an internal reason");
					if (r.length > RESTRICTION_REASON_MAX)
						fail(`Reason is over ${RESTRICTION_REASON_MAX} characters`);
					await report(() =>
						adminPost(`/abuse/organizations/${id}/restrict`, {
							message: m,
							reason: r,
						}),
					);
					finish("Organization restricted");
				}}
			>
				<Field
					label="Message to the customer"
					hint="Shown in their dashboard and in the restriction email. Do not include internal details."
					count={{ value: message.trim().length, max: RESTRICTION_MESSAGE_MAX }}
				>
					<textarea
						rows={5}
						value={message}
						onChange={(e) => setMessage(e.target.value)}
						className={TEXTAREA}
					/>
				</Field>
				<Field
					label="Internal reason"
					hint="Only admins see this (audit log and queue)."
					count={{ value: reason.trim().length, max: RESTRICTION_REASON_MAX }}
				>
					<textarea
						rows={3}
						value={reason}
						onChange={(e) => setReason(e.target.value)}
						placeholder="e.g. Credential-harvest form spoofing a bank, DBL-listed link"
						className={TEXTAREA}
					/>
				</Field>
			</ActionDrawer>
		);
	}

	if (target.kind === "lift") {
		return (
			<ActionDrawer
				open={open}
				onClose={onClose}
				title={`Lift restriction on ${target.name}?`}
				description="Reactivates the organization, clears the restriction and its phishing suspect flag, and dismisses open abuse events. Audit-logged."
				confirmLabel="Lift restriction"
				onConfirm={async () => {
					const r = reason.trim();
					if (!r) fail("Enter a reason");
					if (r.length > RESTRICTION_REASON_MAX)
						fail(`Reason is over ${RESTRICTION_REASON_MAX} characters`);
					await report(() =>
						adminPost(`/abuse/organizations/${id}/lift`, { reason: r }),
					);
					finish("Restriction lifted");
				}}
			>
				<Field
					label="Reason"
					count={{ value: reason.trim().length, max: RESTRICTION_REASON_MAX }}
				>
					<Input.Root>
						<Input.Wrapper>
							<Input.Input
								value={reason}
								autoFocus
								onChange={(e) => setReason(e.target.value)}
								placeholder="e.g. Reviewed with the customer: legitimate login emails"
							/>
						</Input.Wrapper>
					</Input.Root>
				</Field>
			</ActionDrawer>
		);
	}

	const confirmWord = (target.slug || target.name).trim();
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title={`Ban ${target.name}?`}
			description="For egregious phishing or scams. Suspends the organization and bans every member (platform admins and you are never banned). Audit-logged."
			confirmLabel="Ban organization and members"
			destructive
			onConfirm={async () => {
				const r = reason.trim();
				if (!r) fail("Enter a reason");
				if (r.length > RESTRICTION_REASON_MAX)
					fail(`Reason is over ${RESTRICTION_REASON_MAX} characters`);
				if (confirmText.trim() !== confirmWord)
					fail(`Type ${confirmWord} to confirm`);
				await report(() =>
					adminPost(`/spam/organizations/${id}/block`, {
						reason: r,
						banUsers: true,
					}),
				);
				finish("Organization banned");
			}}
		>
			<Note tone="error">
				Members are signed out and cannot sign back in. Use Restrict instead
				when the customer might be legitimate.
			</Note>
			<Field
				label="Reason"
				hint="Internal; stored on the ban and in the audit log."
				count={{ value: reason.trim().length, max: RESTRICTION_REASON_MAX }}
			>
				<textarea
					rows={3}
					value={reason}
					onChange={(e) => setReason(e.target.value)}
					placeholder="e.g. Repeated wallet-drainer phishing after restriction"
					className={TEXTAREA}
				/>
			</Field>
			<Field label={`Type ${confirmWord} to confirm`} hint="Case sensitive.">
				<Input.Root>
					<Input.Wrapper>
						<Input.Input
							value={confirmText}
							onChange={(e) => setConfirmText(e.target.value)}
							placeholder={confirmWord}
							autoComplete="off"
							spellCheck={false}
						/>
					</Input.Wrapper>
				</Input.Root>
			</Field>
		</ActionDrawer>
	);
}

/** Open/close state for `AbuseActionDrawer` that keeps the target while it animates out. */
export function useAbuseActionDrawer(): {
	target: AbuseActionTarget | null;
	open: boolean;
	show: (target: AbuseActionTarget) => void;
	close: () => void;
} {
	const [target, setTarget] = useState<AbuseActionTarget | null>(null);
	const [open, setOpen] = useState(false);
	const show = useCallback((next: AbuseActionTarget) => {
		setTarget(next);
		setOpen(true);
	}, []);
	const close = useCallback(() => setOpen(false), []);
	return { target, open, show, close };
}
