import { formatDuration } from "@acme/audio";
import { BaseError } from "@acme/errors";

export const UploadError = BaseError.subclass("UploadError");

export const MAX_EPISODE_SECONDS = 4 * 60 * 60;

export function describeUpload(seconds: number): string {
  if (seconds > MAX_EPISODE_SECONDS) {
    throw new UploadError("Episode is too long");
  }
  return `Uploading ${formatDuration(seconds)} of audio`;
}
