import { adminGet } from "@fe/console/lib/admin-api";
import useSWR, { type KeyedMutator } from "swr";
import type { UserDetail } from "../types";

export type UseUserDetailResult = {
	data: UserDetail | undefined;
	isLoading: boolean;
	error: unknown;
	mutate: KeyedMutator<UserDetail>;
};

export function useUserDetail(userId: string): UseUserDetailResult {
	const { data, isLoading, error, mutate } = useSWR<UserDetail>(
		userId ? `/users/${userId}` : null,
		() => adminGet<UserDetail>(`/users/${userId}`),
	);
	return { data, isLoading, error, mutate };
}
