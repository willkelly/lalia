// The service while the data of the one before it is still there. Cloudflare
// keeps those classes until `node deploy.mjs --delete-old-data`, and as long
// as it does, they must exist in the code.
import { DurableObject } from "cloudflare:workers";

export { default, Network } from "./worker.mjs";
export class Registration extends DurableObject {
  alarm() {}
}
export class Recovery extends DurableObject {
  alarm() {}
}
