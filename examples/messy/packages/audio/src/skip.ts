import { SKIP_SECONDS } from "../../../apps/player/src/modules/playback/player";

export const skipForward = (position: number) => position + SKIP_SECONDS;
