import { pageMetadata } from "#/app/_lib/page-metadata";
import { RestrictedPage } from "./client";

export const metadata = pageMetadata(
	"Account restricted · Reloop",
	"Sending is paused on this workspace. Message our team to review it.",
);

// Client chat (session/socket gates), not eligible for instant navigation.
export const instant = false;

export default function RestrictedRoute() {
	return <RestrictedPage />;
}
