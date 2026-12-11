import { MAX_EPISODE_SECONDS } from "../../../../studio/src/uploads/validate";

export const isTooLong = (seconds: number) => seconds > MAX_EPISODE_SECONDS;
