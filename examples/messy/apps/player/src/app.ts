import { track } from "@/modules/analytics/track";
import { playNext } from "@/modules/playback/player";
import { normalizeQuery } from "@/modules/search/search";

export function main() {
  track("app_started");
  console.log(normalizeQuery("Deep Space Radio"), playNext({ episodes: [], position: 0 }));
}
