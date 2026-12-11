import { UNRESTRICTED_MAILBOX_SCOPE } from "@reloop/be-inbox/lib/api-key-mailbox-scope";
import { getThreadAttachmentInfo } from "@reloop/be-inbox/lib/mailstore/service";
import { createError } from "evlog";
import { attachmentDownloadUrl } from "../../messages/get-message-attachment/get-message-attachment.controllers";

// Routes check the API key scope first (assertThreadAllowed /
// assertMessageAllowed); the mail store checks the organization.
export async function getThreadAttachmentController(
	threadId: string,
	attachmentId: string,
	organizationId: string,
) {
	const info = await getThreadAttachmentInfo(
		organizationId,
		UNRESTRICTED_MAILBOX_SCOPE,
		threadId,
		attachmentId,
	);
	if (!info) {
		throw createError({
			status: 404,
			message: "Attachment not found",
			why: `Attachment ${attachmentId} was not found in thread ${threadId}`,
			fix: "Verify the attachment ID",
		});
	}
	const { messageId, ...attachment } = info;
	return {
		...attachment,
		downloadUrl: attachmentDownloadUrl(messageId, attachment.id),
	};
}
