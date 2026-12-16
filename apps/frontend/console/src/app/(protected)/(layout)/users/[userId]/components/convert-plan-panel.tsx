"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { adminPost } from "@fe/console/lib/admin-api";
import { cn } from "@reloop/ui/cn";
import * as Input from "@reloop/ui/input";
import { toast } from "sonner";
import type { ConvertMode, UserDetail } from "../types";

/**
 * Converts one of the user's orgs to Pro. Mode and reason live in the parent
 * so they survive closing and reopening the panel.
 */
export function ConvertPlanPanel({
	user,
	convertOrgId,
	convertMode,
	onConvertModeChange: setConvertMode,
	convertReason,
	onConvertReasonChange: setConvertReason,
	onClose,
	onConverted,
}: {
	user: UserDetail;
	convertOrgId: string;
	convertMode: ConvertMode;
	onConvertModeChange: (mode: ConvertMode) => void;
	convertReason: string;
	onConvertReasonChange: (reason: string) => void;
	onClose: () => void;
	onConverted: () => void;
}): React.JSX.Element {
	return (
		<ActionDrawer
			open
			title={"Convert org to Pro?"}
			description="Grants Pro (individual) – 50k emails/month, no daily limit. Audit-logged. Choose Comped for free grant or Paid when payment handled externally."
			confirmLabel={
				convertMode === "paid"
					? "Convert to Pro (paid)"
					: "Convert to Pro (comped)"
			}
			onClose={onClose}
			onConfirm={async () => {
				if (!convertOrgId) throw new Error("Select an organization");
				await adminPost(`/organizations/${convertOrgId}/convert-plan`, {
					targetPlanId: "individual",
					mode: convertMode,
					reason: convertReason || undefined,
				});
				toast.success(`Converted to Pro (${convertMode})`);
				onConverted();
			}}
		>
			<div className="grid gap-3">
				<fieldset
					aria-label="Billing mode"
					className="m-0 inline-flex w-fit min-w-0 gap-1 rounded-xl border-0 bg-bg-weak-50 p-1 ring-1 ring-stroke-soft-100 dark:bg-white/[0.03] dark:ring-stroke-soft-100/40"
				>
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
								"rounded-lg px-3 py-1.5 font-medium text-[12px] transition-colors",
								convertMode === mode
									? "bg-bg-white-0 text-text-strong-950 shadow-xs ring-1 ring-stroke-soft-200 dark:bg-white/[0.08] dark:ring-stroke-soft-100/40"
									: "text-text-sub-600 hover:text-text-strong-950",
							)}
						>
							{label}
						</button>
					))}
				</fieldset>
				<Input.Root size="small" className="rounded-xl">
					<Input.Wrapper>
						<Input.Input
							value={convertReason}
							onChange={(e) => setConvertReason(e.target.value)}
							placeholder="Reason (optional)"
							aria-label="Reason"
						/>
					</Input.Wrapper>
				</Input.Root>
				<p className="text-[12px] text-text-sub-600">
					Org:{" "}
					<span className="font-medium text-text-strong-950">
						{user.organizations.find((o) => o.id === convertOrgId)?.name ??
							convertOrgId}
					</span>
				</p>
			</div>
		</ActionDrawer>
	);
}
