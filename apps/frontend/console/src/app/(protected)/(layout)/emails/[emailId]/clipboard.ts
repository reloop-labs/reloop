import { toast } from "sonner";

export function copyToClipboard(text: string, label: string): void {
	navigator.clipboard.writeText(text);
	toast.success(`${label} copied to clipboard`);
}

export function downloadEml(raw: string, filename: string): void {
	try {
		const normalized = raw.replace(/\r?\n/g, "\r\n");
		const blob = new Blob([normalized], { type: "message/rfc822" });
		const url = URL.createObjectURL(blob);
		const a = document.createElement("a");
		a.href = url;
		a.download = filename.endsWith(".eml") ? filename : `${filename}.eml`;
		document.body.appendChild(a);
		a.click();
		a.remove();
		URL.revokeObjectURL(url);
		toast.success("EML file downloaded");
	} catch {
		toast.error("Failed to download EML file");
	}
}
