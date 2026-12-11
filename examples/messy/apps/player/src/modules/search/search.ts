import { track } from "@/modules/analytics/track";

export function normalizeQuery(query: string): string {
  return query
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9 ]/g, "")
    .split(" ")
    .filter((word) => word.length > 1)
    .join(" ");
}

export function searchFor(query: string): string {
  track("search", { query });
  return normalizeQuery(query);
}
