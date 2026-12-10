/**
 * A stand-in for a Drizzle database/transaction that records every query
 * chain (`select().from().where()...`) and answers it from `respond`.
 */
export type RecordedQuery = {
	op: "select" | "insert" | "update" | "delete";
	calls: Array<{ method: string; args: unknown[] }>;
};

export function createFakeDb(
	respond: (query: RecordedQuery, index: number) => unknown,
): { db: never; queries: RecordedQuery[] } {
	const queries: RecordedQuery[] = [];

	function chain(query: RecordedQuery): unknown {
		const proxy: unknown = new Proxy(() => {}, {
			get(_target, prop) {
				if (prop === "then") {
					const index = queries.indexOf(query);
					const result = Promise.resolve(respond(query, index));
					return result.then.bind(result);
				}
				return (...args: unknown[]) => {
					query.calls.push({ method: String(prop), args });
					return proxy;
				};
			},
		});
		return proxy;
	}

	const db = new Proxy(
		{},
		{
			get(_target, prop) {
				const op = String(prop) as RecordedQuery["op"];
				return (...args: unknown[]) => {
					const query: RecordedQuery = {
						op,
						calls: [{ method: op, args }],
					};
					queries.push(query);
					return chain(query);
				};
			},
		},
	);
	return { db: db as never, queries };
}

export function argsOf(query: RecordedQuery, method: string): unknown[] {
	return query.calls.find((c) => c.method === method)?.args ?? [];
}
