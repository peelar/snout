import { formatDuration } from "@acme/audio";
import { BaseError } from "@acme/errors";

import { nextEpisode, type Queue } from "@/modules/queue/queue";

export const PlaybackError = BaseError.subclass("PlaybackError");

export const SKIP_SECONDS = 30;

export function playNext(queue: Queue): string {
  const episode = nextEpisode(queue);
  if (!episode) {
    throw new PlaybackError("Queue is empty");
  }
  return `Playing ${episode.title} (${formatDuration(episode.durationSeconds)})`;
}
