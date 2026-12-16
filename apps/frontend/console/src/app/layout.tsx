import type { Metadata } from "next";
import "./globals.css";
import { SIDEBAR_COLLAPSED_PRE_PAINT_SCRIPT } from "@fe/console/components/shell/sidebar-collapsed-script";
import SWRProvider from "@fe/console/providers/swr.config";
import { ThemeProvider } from "@fe/console/providers/theme-provider";
import { IconsSprite } from "@reloop/ui/icons-sprite";
import { Toaster } from "@reloop/ui/toast";
import * as Tooltip from "@reloop/ui/tooltip";
import { Inter } from "next/font/google";
import { NuqsAdapter } from "nuqs/adapters/next/app";
import { Suspense } from "react";

export const instant = false;

// Same typeface as the customer dashboard so the console reads as one product.
const inter = Inter({
	subsets: ["latin"],
	variable: "--font-inter",
	display: "swap",
});

export const metadata: Metadata = {
	title: "Reloop Console",
	description: "Reloop Platform Console",
	robots: { index: false, follow: false },
};

export default function RootLayout({
	children,
}: Readonly<{
	children: React.ReactNode;
}>) {
	return (
		<html lang="en" suppressHydrationWarning className={inter.variable}>
			<head>
				<script
					// Static string; runs before paint so loading chrome renders the saved rail width.
					// biome-ignore lint/security/noDangerouslySetInnerHtml: constant inline script, no user input
					dangerouslySetInnerHTML={{
						__html: SIDEBAR_COLLAPSED_PRE_PAINT_SCRIPT,
					}}
				/>
			</head>
			<body
				className="bg-bg-white-0 font-sans text-text-strong-950 antialiased dark:bg-black"
				style={{
					fontFamily:
						"var(--font-inter), -apple-system, BlinkMacSystemFont, 'Segoe UI', Roboto, sans-serif",
				}}
			>
				<NuqsAdapter>
					<ThemeProvider
						attribute="class"
						defaultTheme="system"
						enableSystem
						disableTransitionOnChange
					>
						<SWRProvider>
							<Tooltip.Provider>
								<Suspense>{children}</Suspense>
							</Tooltip.Provider>
							<IconsSprite />
							<Toaster />
						</SWRProvider>
					</ThemeProvider>
				</NuqsAdapter>
			</body>
		</html>
	);
}
