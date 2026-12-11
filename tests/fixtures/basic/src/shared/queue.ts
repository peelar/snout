import { log } from "./log";
export class BaseWorker { run() { log("run"); } }
export class JobQueue { push(x: unknown) { log(String(x)); } }
