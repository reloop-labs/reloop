import { afterEach, beforeEach, expect, mock, test } from "bun:test";
import * as nextHeaders from "next/headers";
import * as nextServer from "next/server";
import type { ReactElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";

// `connection` and `headers` only work inside a Next.js request.
const realNextHeaders = { ...nextHeaders };
mock.module("next/headers", () => ({
	...realNextHeaders,
	headers: async () => new Headers(),
}));
const realNextServer = { ...nextServer };
mock.module("next/server", () => ({
	...realNextServer,
	connection: async () => {},
}));
const { default: UnsubscribePage } = await import(
	"@reloop/links/app/preferences/unsubscribe/[token]/page"
);

const realFetch = globalThis.fetch;
let contactStatus = "subscribed";
let posts: string[] = [];

beforeEach(() => {
	posts = [];
	globalThis.fetch = (async (url: string | URL, init?: RequestInit) => {
		if (init?.method === "POST") posts.push(String(url));
		return Response.json({
			contact: {
				email: "ada@example.com",
				firstName: "Ada",
				lastName: null,
				status: contactStatus,
			},
			organization: { name: "Acme" },
			channels: [],
		});
	}) as typeof fetch;
});
afterEach(() => {
	globalThis.fetch = realFetch;
});

async function openPage(): Promise<string> {
	const page = UnsubscribePage({ params: Promise.resolve({ token: "t" }) });
	const body = page.props.children as ReactElement<object> & {
		type: (props: object) => Promise<ReactElement>;
	};
	return renderToStaticMarkup(await body.type(body.props));
}

test("opening the page asks first and unsubscribes nobody", async () => {
	contactStatus = "subscribed";
	const html = await openPage();
	expect(posts).toEqual([]);
	expect(html).toMatch(/<button[^>]*>Unsubscribe<\/button>/);
	expect(html).not.toContain("been unsubscribed");
});

test("someone who already unsubscribed sees that, without a button", async () => {
	contactStatus = "unsubscribed";
	const html = await openPage();
	expect(posts).toEqual([]);
	expect(html).toContain("been unsubscribed");
	expect(html).not.toContain("<button");
});
