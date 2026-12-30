import axios from "axios";

export const adminApi = axios.create({
	baseURL: "/api/admin/v1",
	withCredentials: true,
});

export async function adminGet<T>(
	path: string,
	params?: Record<string, unknown>,
) {
	const { data } = await adminApi.get<T>(path, { params });
	return data;
}

export async function adminPatch<T>(
	path: string,
	body?: Record<string, unknown>,
) {
	const { data } = await adminApi.patch<T>(path, body);
	return data;
}

export async function adminPost<T>(
	path: string,
	body?: Record<string, unknown>,
) {
	const { data } = await adminApi.post<T>(path, body);
	return data;
}

export async function adminPut<T>(
	path: string,
	body?: Record<string, unknown>,
) {
	const { data } = await adminApi.put<T>(path, body);
	return data;
}

export async function adminDelete<T>(path: string) {
	const { data } = await adminApi.delete<T>(path);
	return data;
}

export function adminErrorMessage(error: unknown): string {
	if (axios.isAxiosError(error)) {
		const payload = error.response?.data as { message?: string } | undefined;
		return payload?.message ?? error.message;
	}
	return error instanceof Error ? error.message : "Request failed";
}
