import { formatTitle } from "./episode-format";

export const describeEpisode = (title: string) => `Episode: ${formatTitle(title)}`;
