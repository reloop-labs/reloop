"use client";

import { KitDrawer } from "@fe/console/components/kit/drawer";
import { adminErrorMessage, adminPatch } from "@fe/console/lib/admin-api";
import * as Button from "@reloop/ui/button";
import { cn } from "@reloop/ui/cn";
import { Icon } from "@reloop/ui/icon";
import { Flame } from "lucide-react";
import Link from "next/link";
import { type ReactElement, type ReactNode, useEffect, useState } from "react";
import { toast } from "sonner";

export type SuspectSeverity = "low" | "medium" | "high" | "critical";
export type SuspectCategory = "spam" | "phishing" | "fraud" | "abuse" | "other";

export type SuspectionDrawerProps = {
	open: boolean;
	onOpenChange: (open: boolean) => void;
	entityType: "user" | "organization";
	entityId: string;
	entityName: string;
	entityIdentifier: string; // email for user, slug for org
	entityEmail?: string | null;
	entitySlug?: string | null;
	initialIsSuspect?: boolean;
	initialReason?: string | null;
	initialSeverity?: SuspectSeverity | null;
	initialCategory?: SuspectCategory | null;
	associatedCount?: number;
	onSuccess?: () => void;
};

const CATEGORIES: Array<{
	id: SuspectCategory;
	label: string;
	desc: string;
	icon: ReactNode;
}> = [
	{
		id: "spam",
		label: "Spamming",
		desc: "Unsolicited cold blasts, high complaints",
		icon: <Flame className="size-3.5" />,
	},
	{
		id: "fraud",
		label: "Scam / Fraud",
		desc: "Impersonation, card scams, stolen credentials",
		icon: <Icon name="shield-cross" className="size-3.5" />,
	},
	{
		id: "phishing",
		label: "Phishing",
		desc: "Lure links, fake login pages, wallet stealers",
		icon: <Icon name="alert-octagon" className="size-3.5" />,
	},
	{
		id: "abuse",
		label: "System Abuse",
		desc: "SMS gateway targets, extreme bounce rate",
		icon: <Icon name="alert-triangle" className="size-3.5" />,
	},
	{
		id: "other",
		label: "Other Discretion",
		desc: "Suspicious sign-up patterns or custom trigger",
		icon: <Icon name="info-outline" className="size-3.5" />,
	},
];

const SEVERITIES: Array<{
	id: SuspectSeverity;
	label: string;
	/** Dot + text colour. */
	tone: string;
	/** Selected card ring/border. */
	active: string;
}> = [
	{
		id: "low",
		label: "Low",
		tone: "text-information-base",
		active:
			"border-information-base/60 bg-information-base/[0.06] ring-information-base/20",
	},
	{
		id: "medium",
		label: "Medium",
		tone: "text-away-base",
		active: "border-away-base/60 bg-away-base/[0.06] ring-away-base/20",
	},
	{
		id: "high",
		label: "High",
		tone: "text-warning-base",
		active:
			"border-warning-base/60 bg-warning-base/[0.06] ring-warning-base/20",
	},
	{
		id: "critical",
		label: "Critical",
		tone: "text-error-base",
		active: "border-error-base/60 bg-error-base/[0.06] ring-error-base/20",
	},
];

const QUICK_REASONS = [
	"Bulk cold spamming pattern",
	"High bounce rate & invalid addresses",
	"Phishing / crypto lure links detected",
	"Stolen credit card scam attempt",
	"SMS gateway email abuse",
	"Disposable email domain cluster",
];

const IDLE_CARD =
	"border-stroke-soft-200 bg-bg-white-0 hover:bg-bg-weak-50 dark:border-stroke-soft-100/40 dark:bg-white/[0.02] dark:hover:bg-white/[0.05]";

function FieldLabel({
	children,
	hint,
	htmlFor,
}: {
	children: ReactNode;
	hint?: ReactNode;
	htmlFor?: string;
}): ReactElement {
	return (
		<div className="flex items-center justify-between gap-2">
			<label
				htmlFor={htmlFor}
				className="font-medium text-[10px] text-text-soft-400 uppercase tracking-wider"
			>
				{children}
			</label>
			{hint ? (
				<span className="text-[11px] text-text-soft-400">{hint}</span>
			) : null}
		</div>
	);
}

export function SuspectionDrawer({
	open,
	onOpenChange,
	entityType,
	entityId,
	entityName,
	entityIdentifier,
	entityEmail,
	entitySlug,
	initialIsSuspect = false,
	initialReason = "",
	initialSeverity = "high",
	initialCategory = "spam",
	associatedCount = 0,
	onSuccess,
}: SuspectionDrawerProps): ReactElement {
	const [isSuspect, setIsSuspect] = useState<boolean>(initialIsSuspect);
	const [reason, setReason] = useState<string>(initialReason || "");
	const [severity, setSeverity] = useState<SuspectSeverity>(
		initialSeverity || "high",
	);
	const [category, setCategory] = useState<SuspectCategory>(
		initialCategory || "spam",
	);
	const [propagate, setPropagate] = useState<boolean>(true);
	const [saving, setSaving] = useState(false);

	useEffect(() => {
		if (open) {
			setIsSuspect(initialIsSuspect);
			setReason(initialReason || "");
			setSeverity(initialSeverity || "high");
			setCategory(initialCategory || "spam");
			setPropagate(true);
		}
	}, [open, initialIsSuspect, initialReason, initialSeverity, initialCategory]);

	const handleSave = async () => {
		setSaving(true);
		try {
			if (entityType === "user") {
				await adminPatch(`/users/${entityId}/suspect`, {
					isSuspect,
					reason: isSuspect ? reason.trim() : null,
					severity: isSuspect ? severity : null,
					category: isSuspect ? category : null,
					flagOrganizations: propagate,
				});
			} else {
				await adminPatch(`/organizations/${entityId}/suspect`, {
					isSuspect,
					reason: isSuspect ? reason.trim() : null,
					severity: isSuspect ? severity : null,
					category: isSuspect ? category : null,
					flagUsers: propagate,
				});
			}

			toast.success(
				isSuspect
					? `Saved straight to database: Marked as suspected ${propagate ? (entityType === "user" ? "and flagged associated orgs" : "and flagged member users") : ""}`
					: "Suspect flag cleared in database",
			);
			onOpenChange(false);
			onSuccess?.();
		} catch (err) {
			toast.error(adminErrorMessage(err));
		} finally {
			setSaving(false);
		}
	};

	const contactEmail =
		entityEmail || (entityType === "user" ? entityIdentifier : null);
	const reasonId = `suspect-reason-${entityId}`;

	return (
		<KitDrawer
			open={open}
			onOpenChange={onOpenChange}
			className="max-w-xl"
			title={
				<span className="flex items-center gap-2">
					Suspection
					<span
						className={cn(
							"inline-flex items-center gap-1 rounded-full px-2 py-0.5 font-medium text-[11px]",
							isSuspect
								? "bg-error-base/10 text-error-base"
								: "bg-success-base/10 text-success-base",
						)}
					>
						<span
							aria-hidden
							className={cn(
								"size-1.5 rounded-full",
								isSuspect ? "bg-error-base" : "bg-success-base",
							)}
						/>
						{isSuspect ? "Suspect" : "Clean"}
					</span>
				</span>
			}
			description="Flag spam / scam abuse straight into the database."
			footer={
				<>
					<Button.Root
						variant="neutral"
						mode="stroke"
						size="small"
						className="rounded-xl"
						disabled={saving}
						onClick={() => onOpenChange(false)}
					>
						Cancel
					</Button.Root>
					<Button.Root
						variant={isSuspect ? "error" : "neutral"}
						mode="filled"
						size="small"
						className="rounded-xl"
						disabled={saving}
						onClick={handleSave}
					>
						{saving
							? "Saving to database…"
							: isSuspect
								? "Save Suspect Status"
								: "Save Clean Status"}
					</Button.Root>
				</>
			}
		>
			<div className="space-y-6">
				{/* Target entity */}
				<div className="rounded-2xl border border-stroke-soft-100 bg-bg-weak-50/50 p-4 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]">
					<div className="flex items-center justify-between gap-3">
						<div className="flex min-w-0 items-center gap-3">
							<div className="flex size-9 shrink-0 items-center justify-center rounded-xl bg-bg-white-0 text-text-sub-600 ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
								<Icon
									name={entityType === "user" ? "user" : "modules"}
									className="size-4"
								/>
							</div>
							<div className="min-w-0">
								<p className="truncate font-medium text-[13px] text-text-strong-950">
									{entityName}
								</p>
								{contactEmail ? (
									<p className="flex min-w-0 items-center gap-1 text-text-sub-600">
										<Icon
											name="mail"
											className="size-3 shrink-0 text-text-soft-400"
										/>
										<span className="truncate font-mono text-[11px]">
											{contactEmail}
										</span>
									</p>
								) : (
									<p className="truncate font-mono text-[11px] text-text-sub-600">
										{entityIdentifier}
									</p>
								)}
								{entitySlug ? (
									<p className="font-mono text-[10px] text-text-soft-400">
										slug: {entitySlug}
									</p>
								) : null}
							</div>
						</div>
						<div className="shrink-0 text-right">
							<span className="rounded-md bg-bg-white-0 px-2 py-0.5 text-[11px] text-text-sub-600 capitalize ring-1 ring-stroke-soft-200 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40">
								{entityType}
							</span>
							{associatedCount > 0 ? (
								<p className="mt-1 text-[11px] text-text-sub-600 tabular-nums">
									{associatedCount}{" "}
									{entityType === "user" ? "organizations" : "members"}
								</p>
							) : null}
						</div>
					</div>

					<div className="mt-3 flex items-center justify-between gap-2 border-stroke-soft-100 border-t pt-3 dark:border-stroke-soft-100/40">
						<span className="text-[11px] text-text-sub-600">
							Inspect sent spam / outbound logs
						</span>
						<Button.Root
							asChild
							variant="neutral"
							mode="stroke"
							size="xxsmall"
							className="rounded-lg"
						>
							<Link
								href={
									entityType === "organization"
										? `/emails?organizationId=${entityId}`
										: `/emails?userId=${entityId}`
								}
								target="_blank"
								rel="noreferrer"
								className="inline-flex items-center gap-1.5 text-[11px]"
							>
								<Icon name="mail" className="size-3" />
								View sent emails
								<Icon name="external-link" className="size-3 opacity-60" />
							</Link>
						</Button.Root>
					</div>
				</div>

				{/* Status */}
				<div className="space-y-2">
					<FieldLabel>Suspect status</FieldLabel>
					<div className="grid grid-cols-2 gap-2">
						<button
							type="button"
							aria-pressed={isSuspect}
							onClick={() => setIsSuspect(true)}
							className={cn(
								"flex flex-col items-start rounded-xl border p-3 text-left transition-colors",
								isSuspect
									? "border-error-base/60 bg-error-base/[0.06] ring-2 ring-error-base/20"
									: IDLE_CARD,
							)}
						>
							<span className="flex w-full items-center justify-between gap-2">
								<span className="font-medium text-[13px] text-error-base">
									Mark as suspect
								</span>
								<Icon
									name="shield-cross"
									className={cn(
										"size-4",
										isSuspect ? "text-error-base" : "text-text-soft-400",
									)}
								/>
							</span>
							<span className="mt-1 text-[11px] text-text-sub-600 leading-snug">
								Flags this account for scamming, spamming, or phishing.
							</span>
						</button>

						<button
							type="button"
							aria-pressed={!isSuspect}
							onClick={() => setIsSuspect(false)}
							className={cn(
								"flex flex-col items-start rounded-xl border p-3 text-left transition-colors",
								!isSuspect
									? "border-success-base/60 bg-success-base/[0.06] ring-2 ring-success-base/20"
									: IDLE_CARD,
							)}
						>
							<span className="flex w-full items-center justify-between gap-2">
								<span className="font-medium text-[13px] text-success-base">
									Clear suspect flag
								</span>
								<Icon
									name="shield-check"
									className={cn(
										"size-4",
										!isSuspect ? "text-success-base" : "text-text-soft-400",
									)}
								/>
							</span>
							<span className="mt-1 text-[11px] text-text-sub-600 leading-snug">
								Restores clean standing and clears suspicion marks.
							</span>
						</button>
					</div>
				</div>

				{isSuspect ? (
					<>
						{/* Category */}
						<div className="space-y-2">
							<FieldLabel>Category</FieldLabel>
							<div className="grid grid-cols-2 gap-2 sm:grid-cols-3">
								{CATEGORIES.map((cat) => {
									const selected = category === cat.id;
									return (
										<button
											key={cat.id}
											type="button"
											aria-pressed={selected}
											onClick={() => setCategory(cat.id)}
											className={cn(
												"flex flex-col items-start rounded-xl border p-2.5 text-left transition-colors",
												selected
													? "border-stroke-strong-950 bg-bg-weak-50 text-text-strong-950 ring-1 ring-stroke-strong-950 dark:bg-white/[0.06]"
													: cn(IDLE_CARD, "text-text-sub-600"),
											)}
										>
											<span className="flex w-full items-center justify-between gap-2">
												<span className="font-medium text-[12px]">
													{cat.label}
												</span>
												<span className="opacity-70">{cat.icon}</span>
											</span>
											<span className="mt-0.5 line-clamp-1 text-[10px] text-text-sub-600">
												{cat.desc}
											</span>
										</button>
									);
								})}
							</div>
						</div>

						{/* Severity */}
						<div className="space-y-2">
							<FieldLabel>Risk / severity</FieldLabel>
							<div className="grid grid-cols-4 gap-2">
								{SEVERITIES.map((sev) => {
									const selected = severity === sev.id;
									return (
										<button
											key={sev.id}
											type="button"
											aria-pressed={selected}
											onClick={() => setSeverity(sev.id)}
											className={cn(
												"flex items-center justify-center gap-1.5 rounded-xl border px-1 py-2 font-medium text-[12px] transition-colors",
												selected ? cn(sev.active, "ring-2") : IDLE_CARD,
												sev.tone,
											)}
										>
											<span
												aria-hidden
												className="size-1.5 rounded-full bg-current"
											/>
											{sev.label}
										</button>
									);
								})}
							</div>
						</div>

						{/* Reason */}
						<div className="space-y-2">
							<FieldLabel htmlFor={reasonId} hint="Saved directly into DB">
								Reason & evidence
							</FieldLabel>
							<textarea
								id={reasonId}
								rows={3}
								value={reason}
								onChange={(e) => setReason(e.target.value)}
								placeholder="Describe reasons why this user/org is suspected of spamming, scamming, or fraud..."
								className="block w-full resize-none rounded-xl border border-stroke-soft-200 bg-bg-white-0 p-3 text-[13px] text-text-strong-950 outline-none transition placeholder:text-text-soft-400 focus:border-stroke-strong-950 focus:ring-1 focus:ring-stroke-strong-950 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]"
							/>
							<div className="flex flex-wrap gap-1.5 pt-1">
								{QUICK_REASONS.map((qr) => (
									<button
										key={qr}
										type="button"
										onClick={() =>
											setReason((prev) => (prev ? `${prev}; ${qr}` : qr))
										}
										className="rounded-lg bg-bg-weak-50 px-2 py-0.5 text-[11px] text-text-sub-600 ring-1 ring-stroke-soft-200 transition-colors hover:text-text-strong-950 dark:bg-white/[0.04] dark:ring-stroke-soft-100/40"
									>
										+ {qr}
									</button>
								))}
							</div>
						</div>
					</>
				) : (
					<div className="rounded-xl border border-success-base/25 bg-success-base/[0.05] p-3.5 text-[12px]">
						<p className="font-medium text-success-base">
							Clearing suspect flag
						</p>
						<p className="mt-1 text-text-sub-600">
							This entity will be marked as normal in the database. Suspicion
							reason, category, and severity will be cleared.
						</p>
					</div>
				)}

				{/* Propagate */}
				<label className="flex cursor-pointer items-start gap-3 rounded-xl border border-stroke-soft-200 bg-bg-weak-50/40 p-3.5 dark:border-stroke-soft-100/40 dark:bg-white/[0.02]">
					<input
						type="checkbox"
						checked={propagate}
						onChange={(e) => setPropagate(e.target.checked)}
						className="mt-0.5 size-4 rounded border-stroke-soft-200 accent-text-strong-950"
					/>
					<span className="min-w-0">
						<span className="block font-medium text-[12px] text-text-strong-950">
							{entityType === "user"
								? "Save at org level as well (Also flag associated organizations)"
								: "Save at user level as well (Also flag member users)"}
						</span>
						<span className="mt-0.5 block text-[11px] text-text-sub-600 leading-snug">
							{entityType === "user"
								? "Synchronizes the suspect mark into the database for all organizations this user belongs to, preventing evasion."
								: "Synchronizes the suspect mark into the database for all user members within this organization."}
						</span>
					</span>
				</label>
			</div>
		</KitDrawer>
	);
}
