"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import {
	adminErrorMessage,
	adminPatch,
	adminPost,
} from "@fe/console/lib/admin-api";
import { cn } from "@reloop/ui/cn";
import * as Input from "@reloop/ui/input";
import axios from "axios";
import { type ReactElement, type ReactNode, useState } from "react";
import { toast } from "sonner";
import {
	type BlockTarget,
	type CapTarget,
	type OrgDetail,
	type OrgMutate,
	planLabel,
} from "../types";

// Each drawer stays mounted while closed, so typed input survives closing and
// reopening it (same as when the state lived on the page).

type PanelProps = {
	data: OrgDetail;
	open: boolean;
	onClose: () => void;
	mutate: OrgMutate;
};

/** Runs an admin call; on failure toasts the API message and rethrows (keeps the drawer open). */
async function reportFailure<T>(call: () => Promise<T>): Promise<T> {
	try {
		return await call();
	} catch (error) {
		toast.error(adminErrorMessage(error));
		throw error;
	}
}

function Field({
	label,
	children,
}: {
	label: string;
	children: ReactNode;
}): ReactElement {
	return (
		// biome-ignore lint/a11y/noLabelWithoutControl: the control is passed as children
		<label className="block space-y-1.5">
			<span className="font-medium text-[12px] text-text-strong-950">
				{label}
			</span>
			{children}
		</label>
	);
}

function TextField({
	label,
	value,
	onChange,
	placeholder,
	type = "text",
	min,
	max,
	autoFocus,
}: {
	label: string;
	value: string;
	onChange: (value: string) => void;
	placeholder?: string;
	type?: "text" | "number";
	min?: number;
	max?: number;
	autoFocus?: boolean;
}): ReactElement {
	return (
		<Field label={label}>
			<Input.Root>
				<Input.Wrapper>
					<Input.Input
						type={type}
						min={min}
						max={max}
						value={value}
						autoFocus={autoFocus}
						onChange={(e) => onChange(e.target.value)}
						placeholder={placeholder}
					/>
				</Input.Wrapper>
			</Input.Root>
		</Field>
	);
}

function Note({ children }: { children: ReactNode }): ReactElement {
	return (
		<p className="rounded-xl bg-bg-weak-50 px-3 py-2.5 text-[12px] text-text-sub-600 leading-relaxed dark:bg-white/[0.04]">
			{children}
		</p>
	);
}

export function UnblockSendingPanel({
	data,
	open,
	onClose,
	mutate,
}: PanelProps): ReactElement {
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title={`Unblock sending for ${data.name}?`}
			description="Releases the reputation pause, sets the organization to active and clears its suspect flag. Members are not changed. This action is audit-logged."
			confirmLabel="Unblock sending"
			onConfirm={async () => {
				await reportFailure(() =>
					adminPost(`/spam/organizations/${data.id}/unblock`, {
						reason: "Sending pause released by platform admin",
					}),
				);
				toast.success("Sending unblocked");
				onClose();
				mutate();
			}}
		/>
	);
}

export function SuspendPanel({
	data,
	open,
	onClose,
	mutate,
}: PanelProps): ReactElement {
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title={`Suspend ${data.name}?`}
			description="Members will lose access until reactivated. This action is audit-logged."
			confirmLabel="Suspend organization"
			destructive
			onConfirm={async () => {
				await reportFailure(() =>
					adminPatch(`/organizations/${data.id}/status`, {
						status: "suspended",
						reason: "Suspended by platform admin",
					}),
				);
				toast.success("Organization suspended");
				onClose();
				mutate();
			}}
		/>
	);
}

export function TopupPanel({
	data,
	open,
	onClose,
	mutate,
}: PanelProps): ReactElement {
	const [topupAmount, setTopupAmount] = useState("1000");
	const [topupReason, setTopupReason] = useState("");
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title="Top up credits"
			description="Add credits to this organization. This action is audit-logged."
			confirmLabel="Top up"
			onConfirm={async () => {
				const amount = Number(topupAmount);
				if (!Number.isFinite(amount) || amount <= 0) {
					toast.error("Enter a positive amount");
					throw new Error("invalid amount");
				}
				await reportFailure(() =>
					adminPost("/credits/topup", {
						organizationId: data.id,
						amount,
						reason: topupReason || "Manual top-up from admin",
					}),
				);
				toast.success(`Added ${amount} credits`);
				onClose();
				mutate();
			}}
		>
			<TextField
				label="Amount"
				type="number"
				min={1}
				value={topupAmount}
				onChange={setTopupAmount}
				placeholder="Amount"
				autoFocus
			/>
			<TextField
				label="Reason"
				value={topupReason}
				onChange={setTopupReason}
				placeholder="Reason (optional)"
			/>
		</ActionDrawer>
	);
}

export function ConvertPlanPanel({
	data,
	open,
	onClose,
	mutate,
}: PanelProps): ReactElement {
	const [convertMode, setConvertMode] = useState<"comped" | "paid">("comped");
	const [convertReason, setConvertReason] = useState("");
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title={`Convert ${data.name} to Pro?`}
			description="Grants Pro (individual) – 50k emails/month, no daily limit, 5 inboxes/webhooks. Audit-logged. Use Comped for free grants or Paid when payment handled externally."
			confirmLabel={
				convertMode === "paid"
					? "Convert to Pro (paid)"
					: "Convert to Pro (comped)"
			}
			onConfirm={async () => {
				await reportFailure(() =>
					adminPost(`/organizations/${data.id}/convert-plan`, {
						targetPlanId: "individual",
						mode: convertMode,
						reason: convertReason || undefined,
					}),
				);
				toast.success(`Converted to Pro (${convertMode}) – 50k emails/month`);
				onClose();
				mutate();
			}}
		>
			<Field label="Mode">
				<div className="grid grid-cols-2 gap-1 rounded-xl bg-bg-weak-50 p-1 dark:bg-white/[0.04]">
					{(
						[
							["comped", "Comped (free)"],
							["paid", "Paid (external)"],
						] as const
					).map(([mode, label]) => (
						<button
							key={mode}
							type="button"
							aria-pressed={convertMode === mode}
							onClick={() => setConvertMode(mode)}
							className={cn(
								"h-8 rounded-lg font-medium text-[12px] transition-colors",
								convertMode === mode
									? "bg-bg-white-0 text-text-strong-950 shadow-xs dark:bg-white/[0.1]"
									: "text-text-sub-600 hover:text-text-strong-950",
							)}
						>
							{label}
						</button>
					))}
				</div>
			</Field>
			<TextField
				label="Reason"
				value={convertReason}
				onChange={setConvertReason}
				placeholder="Reason (optional) – e.g. sales comp, migration"
			/>
			<Note>
				Current: {planLabel(data.plan?.planId)} → Pro.{" "}
				{data.plan?.planId && data.plan.planId !== "free"
					? "Already Pro or higher – conversion blocked."
					: `New quota: 50,000/month; credits will be topped to ${Math.max(0, 50000 - (data.credits?.creditsUsed ?? 0)).toLocaleString()} remaining.`}
			</Note>
		</ActionDrawer>
	);
}

export function DowngradePanel({
	data,
	open,
	onClose,
	mutate,
}: PanelProps): ReactElement {
	const [downgradeReason, setDowngradeReason] = useState("");
	return (
		<ActionDrawer
			open={open}
			onClose={onClose}
			title={`Downgrade ${data.name} to Free?`}
			description="Closes the current billing period, resets monthly emails to the Free allowance and pauses inboxes over the Free limit (re-enabled on upgrade). Moves to Pay as you go instead while prepaid credits are unexpired. Audit-logged. Paying customers: cancel in Polar instead."
			confirmLabel="Downgrade to Free"
			destructive
			onConfirm={async () => {
				try {
					const result = await adminPost<{ planId: string }>(
						`/organizations/${data.id}/downgrade-plan`,
						{ reason: downgradeReason || undefined },
					);
					toast.success(`Downgraded to ${planLabel(result.planId)}`);
					onClose();
					setDowngradeReason("");
					mutate();
				} catch (error) {
					const fix = axios.isAxiosError(error)
						? (error.response?.data as { fix?: string } | undefined)?.fix
						: undefined;
					toast.error(adminErrorMessage(error), { description: fix });
				}
			}}
		>
			<TextField
				label="Reason"
				value={downgradeReason}
				onChange={setDowngradeReason}
				placeholder="Reason (optional) – e.g. comp ended"
				autoFocus
			/>
			<Note>Current: {planLabel(data.plan?.planId)} → Free.</Note>
		</ActionDrawer>
	);
}

export function DomainCapPanel({
	target,
	onChange,
	mutate,
}: {
	target: CapTarget | null;
	onChange: (target: CapTarget | null) => void;
	mutate: OrgMutate;
}): ReactElement {
	const [savingCap, setSavingCap] = useState(false);
	// Keep the last target so the drawer's content stays put while it animates out.
	const [shown, setShown] = useState<CapTarget | null>(target);
	if (target && target !== shown) setShown(target);
	const capTarget = target ?? shown;
	return (
		<ActionDrawer
			open={Boolean(target)}
			onClose={() => (savingCap ? null : onChange(null))}
			title={`Increase limit for ${capTarget?.domain ?? "domain"}?`}
			description={`Current effective cap: ${capTarget?.current ?? "Dynamic"} / day. Set a higher daily cap (takes effect immediately, resets still at 00:00 UTC). Audit-logged. Clear to restore the automatic age-based cap.`}
			confirmLabel={savingCap ? "Saving…" : "Set cap"}
			onConfirm={async () => {
				if (!target) return;
				const amount = Number(target.value);
				if (!Number.isInteger(amount) || amount < 1 || amount > 1000000) {
					toast.error("Enter a whole number between 1 and 1,000,000");
					throw new Error("invalid cap");
				}
				try {
					setSavingCap(true);
					await adminPatch(`/domains/${target.id}/cap`, {
						dailyCapOverride: amount,
						reason: target.reason || "Limit raised by admin",
					});
					toast.success(`Daily cap for ${target.domain} set to ${amount}`);
					onChange(null);
					mutate();
				} finally {
					setSavingCap(false);
				}
			}}
		>
			{capTarget ? (
				<>
					<TextField
						label="New daily cap"
						type="number"
						min={1}
						max={1000000}
						value={capTarget.value}
						onChange={(value) => target && onChange({ ...target, value })}
						placeholder="New daily cap"
						autoFocus
					/>
					<TextField
						label="Reason"
						value={capTarget.reason}
						onChange={(reason) => target && onChange({ ...target, reason })}
						placeholder="Reason (audit log)"
					/>
					<button
						type="button"
						disabled={savingCap || !target}
						onClick={async () => {
							if (!target) return;
							try {
								setSavingCap(true);
								await adminPatch(`/domains/${target.id}/cap`, {
									dailyCapOverride: null,
									reason: target.reason || "Override cleared by admin",
								});
								toast.success(`Restored automatic cap for ${target.domain}`);
								onChange(null);
								mutate();
							} catch {
								toast.error("Failed to clear override");
							} finally {
								setSavingCap(false);
							}
						}}
						className="text-[12px] text-text-sub-600 underline underline-offset-2 hover:text-text-strong-950 disabled:opacity-50"
					>
						Restore automatic cap instead
					</button>
				</>
			) : null}
		</ActionDrawer>
	);
}

export function DomainBlockPanel({
	target,
	message,
	onMessageChange,
	onClose,
	mutate,
}: {
	target: BlockTarget | null;
	message: string;
	onMessageChange: (message: string) => void;
	onClose: () => void;
	mutate: OrgMutate;
}): ReactElement {
	const [shown, setShown] = useState<BlockTarget | null>(target);
	if (target && target !== shown) setShown(target);
	const domain = (target ?? shown)?.domain ?? "domain";
	return (
		<ActionDrawer
			open={Boolean(target)}
			onClose={() => {
				onClose();
				onMessageChange("");
			}}
			title={`Disable sending from ${domain}?`}
			description="Every send from this domain (API, SMTP, campaigns, automations) is rejected with your reason until you re-enable it. DNS re-verification does not lift the block. Audit-logged."
			confirmLabel="Disable domain"
			destructive
			onConfirm={async () => {
				if (!target) return;
				const trimmed = message.trim();
				if (!trimmed) {
					toast.error("Add a reason for the customer");
					throw new Error("missing reason");
				}
				try {
					await adminPost(`/domains/${target.id}/block`, {
						message: trimmed,
					});
					toast.success(`Sending disabled for ${target.domain}`);
					onClose();
					onMessageChange("");
					mutate();
				} catch (err) {
					toast.error("Failed to disable domain");
					throw err;
				}
			}}
		>
			<Field label="Reason shown to the customer">
				<textarea
					rows={4}
					maxLength={500}
					value={message}
					onChange={(e) => onMessageChange(e.target.value)}
					placeholder="e.g. Sending is paused while we review a phishing report. Contact support to appeal."
					className="block w-full resize-none rounded-xl border border-stroke-soft-200 bg-bg-white-0 p-3 text-[13px] text-text-strong-950 outline-none transition placeholder:text-text-soft-400 focus:border-text-strong-950 focus:ring-1 focus:ring-text-strong-950 dark:border-stroke-soft-100/40 dark:bg-black dark:focus:border-white dark:focus:ring-white"
				/>
			</Field>
			<p className="text-right text-[11px] text-text-soft-400 tabular-nums">
				{message.length}/500
			</p>
		</ActionDrawer>
	);
}
