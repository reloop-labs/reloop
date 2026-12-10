import {
	AbortMultipartUploadCommand,
	CompleteMultipartUploadCommand,
	CreateMultipartUploadCommand,
	DeleteObjectsCommand,
	GetObjectCommand,
	ListObjectsV2Command,
	PutObjectCommand,
	type S3Client,
	UploadPartCommand,
} from "@aws-sdk/client-s3";
import { contactsConfig } from "@be/contacts/contacts.config";
import { s3Client } from "@be/contacts/lib/s3";

const EXPORT_PREFIX = "exports";

/** S3's minimum size for every multipart part except the last. */
export const MIN_PART_BYTES = 5 * 1024 * 1024;

type S3Sender = Pick<S3Client, "send">;

/** Only keys written by {@link exportFileKey} are ever deleted by cleanup. */
const EXPORT_KEY_PATTERN = /^exports\/[^/]+\/exp_[A-Za-z0-9]+\.csv$/;

export function exportFileKey(
	organizationId: string,
	exportId: string,
): string {
	return `${EXPORT_PREFIX}/${organizationId}/${exportId}.csv`;
}

/**
 * Uploads a CSV as it is generated instead of holding the whole file in
 * memory: rows are buffered up to one multipart part (5 MB) at a time.
 * Files smaller than one part go up as a single PutObject.
 */
export class CsvExportUpload {
	private readonly encoder = new TextEncoder();
	private chunks: Uint8Array[] = [];
	private buffered = 0;
	private uploadId: string | undefined;
	private readonly parts: Array<{ ETag: string; PartNumber: number }> = [];

	constructor(
		private readonly key: string,
		private readonly client: S3Sender = s3Client,
		private readonly bucket: string = contactsConfig.S3.BUCKET,
	) {}

	async write(text: string): Promise<void> {
		const bytes = this.encoder.encode(text);
		this.chunks.push(bytes);
		this.buffered += bytes.byteLength;
		if (this.buffered >= MIN_PART_BYTES) {
			await this.flushPart();
		}
	}

	private takeBuffer(): Uint8Array {
		const body = new Uint8Array(this.buffered);
		let offset = 0;
		for (const chunk of this.chunks) {
			body.set(chunk, offset);
			offset += chunk.byteLength;
		}
		this.chunks = [];
		this.buffered = 0;
		return body;
	}

	private async flushPart(): Promise<void> {
		if (!this.uploadId) {
			const created = await this.client.send(
				new CreateMultipartUploadCommand({
					Bucket: this.bucket,
					Key: this.key,
					ContentType: "text/csv; charset=utf-8",
				}),
			);
			if (!created.UploadId) throw new Error("S3 returned no UploadId");
			this.uploadId = created.UploadId;
		}
		const PartNumber = this.parts.length + 1;
		const result = await this.client.send(
			new UploadPartCommand({
				Bucket: this.bucket,
				Key: this.key,
				UploadId: this.uploadId,
				PartNumber,
				Body: this.takeBuffer(),
			}),
		);
		if (!result.ETag)
			throw new Error(`S3 returned no ETag for part ${PartNumber}`);
		this.parts.push({ ETag: result.ETag, PartNumber });
	}

	async complete(): Promise<void> {
		if (!this.uploadId) {
			await this.client.send(
				new PutObjectCommand({
					Bucket: this.bucket,
					Key: this.key,
					Body: this.takeBuffer(),
					ContentType: "text/csv; charset=utf-8",
				}),
			);
			return;
		}
		if (this.buffered > 0) await this.flushPart();
		await this.client.send(
			new CompleteMultipartUploadCommand({
				Bucket: this.bucket,
				Key: this.key,
				UploadId: this.uploadId,
				MultipartUpload: { Parts: this.parts },
			}),
		);
	}

	/** Best-effort: drops uploaded parts so a failed export leaves nothing behind. */
	async abort(): Promise<void> {
		this.chunks = [];
		this.buffered = 0;
		if (!this.uploadId) return;
		try {
			await this.client.send(
				new AbortMultipartUploadCommand({
					Bucket: this.bucket,
					Key: this.key,
					UploadId: this.uploadId,
				}),
			);
		} catch {
			// An S3 lifecycle rule for incomplete uploads is the backstop.
		}
	}
}

/** Streams the stored CSV; the caller pipes it into the response. */
export async function openExportCsvStream(
	key: string,
	client: S3Sender = s3Client,
): Promise<ReadableStream<Uint8Array>> {
	const result = await client.send(
		new GetObjectCommand({
			Bucket: contactsConfig.S3.BUCKET,
			Key: key,
		}),
	);
	if (!result.Body) {
		throw new Error(`Empty object for key ${key}`);
	}
	return result.Body.transformToWebStream() as ReadableStream<Uint8Array>;
}

/**
 * Deletes export files older than `maxAgeMs`. The download link stops
 * working at 7 days, but without this the CSV (the org's whole audience)
 * stayed in the bucket forever. Returns the number of objects deleted.
 */
export async function deleteExpiredExports(
	maxAgeMs: number,
	now: Date = new Date(),
	client: S3Sender = s3Client,
	bucket: string = contactsConfig.S3.BUCKET,
): Promise<number> {
	const cutoff = now.getTime() - maxAgeMs;
	let deleted = 0;
	let ContinuationToken: string | undefined;
	do {
		const page = await client.send(
			new ListObjectsV2Command({
				Bucket: bucket,
				Prefix: `${EXPORT_PREFIX}/`,
				ContinuationToken,
				MaxKeys: 1000,
			}),
		);
		const expired = (page.Contents ?? [])
			.filter(
				(object) =>
					object.Key &&
					EXPORT_KEY_PATTERN.test(object.Key) &&
					object.LastModified &&
					object.LastModified.getTime() < cutoff,
			)
			.map((object) => ({ Key: object.Key as string }));
		if (expired.length > 0) {
			await client.send(
				new DeleteObjectsCommand({
					Bucket: bucket,
					Delete: { Objects: expired, Quiet: true },
				}),
			);
			deleted += expired.length;
		}
		ContinuationToken = page.IsTruncated
			? page.NextContinuationToken
			: undefined;
	} while (ContinuationToken);
	return deleted;
}
