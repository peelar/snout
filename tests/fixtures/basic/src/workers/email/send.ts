import { BaseWorker, JobQueue } from "@/shared/queue";
import { invoice } from "../billing/invoice";
export class EmailWorker extends BaseWorker {}
export const q = new JobQueue();
export const sent = invoice;
