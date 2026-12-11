import { JobQueue } from "@/shared/queue";
import { render } from "./render";
export const t = () => render(new JobQueue());
