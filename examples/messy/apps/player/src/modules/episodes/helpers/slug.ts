import { BaseError } from "@acme/errors/src/base-error";
import slugify from "slugify";

export const SlugError = BaseError.subclass("SlugError");

export const toSlug = (title: string) => slugify(title, { lower: true });

export function normalizeQuery(query: string): string {
  return query
    .toLowerCase()
    .normalize("NFKD")
    .replace(/[^a-z0-9 ]/g, "")
    .split(" ")
    .filter((word) => word.length > 1)
    .join(" ");
}
