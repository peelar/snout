import { JobQueue } from "@/shared/queue";
import { BaseWorker } from "@/shared/queue";
// The router defines a worker: belongs in workers/.
export class RetryWorker extends BaseWorker {}
export const processJobQueue = new JobQueue();
