"use client";

import { ActionDrawer } from "@fe/console/components/kit/action-drawer";
import { authClient } from "@reloop/auth/client";
import { PLATFORM_ADMIN_ROLE } from "@reloop/auth/roles";
import { toast } from "sonner";
import type { UserDetail } from "../types";

export function BanUserPanel({
	user,
	onClose,
	onChanged,
}: {
	user: UserDetail;
	onClose: () => void;
	onChanged: () => void;
}): React.JSX.Element {
	return (
		<ActionDrawer
			open
			title={`Ban ${user.email}?`}
			description="They will be unable to sign in until unbanned."
			confirmLabel="Ban user"
			destructive
			onClose={onClose}
			onConfirm={async () => {
				const { error: err } = await authClient.admin.banUser({
					userId: user.id,
					banReason: "Banned by platform admin",
				});
				if (err) {
					toast.error(err.message || "Failed to ban user");
					throw new Error(err.message);
				}
				toast.success("User banned");
				onClose();
				onChanged();
			}}
		/>
	);
}

export function PromoteUserPanel({
	user,
	onClose,
	onChanged,
}: {
	user: UserDetail;
	onClose: () => void;
	onChanged: () => void;
}): React.JSX.Element {
	return (
		<ActionDrawer
			open
			title={`Promote ${user.email}?`}
			description="Grants platform super-admin access across all organizations."
			confirmLabel="Make super-admin"
			onClose={onClose}
			onConfirm={async () => {
				const { error: err } = await authClient.admin.setRole({
					userId: user.id,
					role: PLATFORM_ADMIN_ROLE,
				});
				if (err) {
					toast.error(err.message || "Failed to promote user");
					throw new Error(err.message);
				}
				toast.success("User promoted to super-admin");
				onClose();
				onChanged();
			}}
		/>
	);
}

export function ImpersonateUserPanel({
	user,
	onClose,
}: {
	user: UserDetail;
	onClose: () => void;
}): React.JSX.Element {
	return (
		<ActionDrawer
			open
			title={`Impersonate ${user.email}?`}
			description="You will leave the console for the customer dashboard. A banner stays visible until you stop."
			confirmLabel="Start impersonation"
			destructive
			onClose={onClose}
			onConfirm={async () => {
				const { error: err } = await authClient.admin.impersonateUser({
					userId: user.id,
				});
				if (err) {
					toast.error(err.message || "Failed to impersonate");
					throw new Error(err.message);
				}
				toast.success("Impersonation started");
				window.location.href = "/dashboard";
			}}
		/>
	);
}
