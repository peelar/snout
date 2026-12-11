import { type Episode } from "@/modules/episodes/episode";
import { MAX_QUEUE_LENGTH } from "@/modules/episodes/limits";

export type Queue = { episodes: Episode[]; position: number };

export function enqueue(queue: Queue, episode: Episode): Queue {
  if (queue.episodes.length >= MAX_QUEUE_LENGTH) return queue;
  return { ...queue, episodes: [...queue.episodes, episode] };
}

export function nextEpisode(queue: Queue): Episode | undefined {
  return queue.episodes[queue.position + 1];
}
