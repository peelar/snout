import { SKIP_SECONDS } from "@/modules/playback/player";

export type Episode = { id: string; title: string; durationSeconds: number };

export function sortByTitle(episodes: Episode[]): Episode[] {
  return [...episodes].sort((a, b) => a.title.localeCompare(b.title));
}

export const skipCount = (episode: Episode) => Math.floor(episode.durationSeconds / SKIP_SECONDS);
