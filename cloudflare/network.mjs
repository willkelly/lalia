import { DurableObject } from "cloudflare:workers";
import { same } from "./bytes.mjs";
import rules from "./rules.wasm";

const ops = ["start", "ask", "join", "change", "read", "signed", "newest", "listed", "device"];
const access = ["founder", "role", "none"];
const tenMinutes = 600_000;
const unhex = text => Uint8Array.fromHex(text);
const text = data => new TextDecoder().decode(data);

// The one roster of the network: one object, one queue, one line of versions.
export class Network extends DurableObject {
  constructor(ctx, env) {
    super(ctx, env);
    this.sql = ctx.storage.sql;
    this.sql.exec(`CREATE TABLE IF NOT EXISTS roster (one INTEGER PRIMARY KEY CHECK (one = 1), bytes BLOB NOT NULL);
      CREATE TABLE IF NOT EXISTS logins (member TEXT PRIMARY KEY, id TEXT NOT NULL UNIQUE, challenge TEXT NOT NULL,
        name TEXT NOT NULL, access TEXT NOT NULL, ends INTEGER NOT NULL, device TEXT)`);
  }

  // One input at a time, to its end: signing waits, and nothing may come
  // between a roster and its signature. A fault starts the object afresh, from
  // what is stored.
  #alone(work) {
    return this.ctx.blockConcurrencyWhile(work);
  }

  // One call of the rules in Rust. They check the stored roster at the start,
  // like every device does.
  #call(op, ...parts) {
    if (!this.rules) {
      this.rules = new WebAssembly.Instance(rules).exports;
      const saved = this.sql.exec("SELECT bytes FROM roster").toArray()[0];
      const start = [unhex(this.env.NETWORK_ID), unhex(this.env.SIGNER), new Uint8Array(saved?.bytes ?? 0)];
      if (this.#call("start", ...start).kind !== "holds") throw new Error("The stored roster is not valid");
    }
    const size = parts.reduce((sum, part) => sum + part.length, 0);
    let at = this.rules.input(size);
    for (const part of parts) {
      new Uint8Array(this.rules.memory.buffer, at, part.length).set(part);
      at += part.length;
    }
    const length = this.rules.call(ops.indexOf(op));
    const output = new Uint8Array(this.rules.memory.buffer, this.rules.output(), length).slice();
    return { kind: ["holds", "sign", "refused"][output[0]], data: output.subarray(1) };
  }

  async #member(id) {
    const key = await crypto.subtle.importKey("raw", unhex(this.env.MEMBER_KEY), { name: "HMAC", hash: "SHA-256" },
      false, ["sign"]);
    const data = new TextEncoder().encode(`lalia/member/v1\n${this.env.NETWORK_ID}\n${id}\n`);
    return new Uint8Array(await crypto.subtle.sign("HMAC", key, data));
  }

  async #sign(message) {
    const key = await crypto.subtle.importKey("pkcs8", unhex(this.env.ROSTER_SIGNING_KEY), "Ed25519", false, ["sign"]);
    return new Uint8Array(await crypto.subtle.sign("Ed25519", key, message));
  }

  // Keeps a login that may come in. Otherwise gives the reason.
  login(id, challenge, person) {
    return this.#alone(async () => {
      const member = await this.#member(person.id);
      const answer = this.#call("ask", Uint8Array.of(access.indexOf(person.access)), member);
      if (answer.kind === "refused") return text(answer.data);
      this.sql.exec("DELETE FROM logins WHERE ends <= ?", Date.now());
      this.sql.exec("INSERT OR REPLACE INTO logins VALUES (?, ?, ?, ?, ?, ?, NULL)", member.toHex(), id, challenge,
        person.name, person.access, Date.now() + tenMinutes);
      return null;
    });
  }

  // Whether the device may use the relays. Fails without a roster, so that
  // they go on with what they know.
  listed(device) {
    return this.#alone(async () => {
      if (!this.#call("newest").data.length) throw new Error("There is no roster");
      return this.#call("listed", unhex(device)).kind === "holds";
    });
  }

  ask(kind, code, message) {
    return this.#alone(async () => {
      let login = null;
      const who = [];
      if (code) {
        [login] = this.sql.exec("SELECT * FROM logins WHERE id = ? AND ends > ?", code.id, Date.now()).toArray();
        if (!login || !same(login.challenge, code.challenge)) return { refused: "expired" };
        who.push(Uint8Array.of(access.indexOf(login.access)), unhex(login.member));
      }
      let device = null;
      if (kind === "join") {
        const { kind: read, data } = this.#call("device", message);
        if (read === "refused") return { refused: text(data) };
        device = data.toHex();
      }
      if (login?.device && device && login.device !== device) return { refused: "expired" };
      let answer = this.#call(kind, ...who, message);
      if (answer.kind === "sign") {
        answer = this.#call("signed", await this.#sign(answer.data));
        // The rules made this roster, so only the key can be wrong.
        if (answer.kind !== "holds") throw new Error("The signature does not fit");
      }
      const newest = this.#call("newest").data;
      this.ctx.storage.transactionSync(() => {
        if (newest.length) {
          this.sql.exec(`INSERT INTO roster VALUES (1, ?1) ON CONFLICT (one) DO UPDATE SET bytes = ?1
            WHERE bytes <> ?1`, newest);
        }
        if (device && answer.kind === "holds") {
          this.sql.exec("UPDATE logins SET device = ? WHERE id = ?", device, code.id);
        }
      });
      const refused = answer.kind === "refused" ? text(answer.data) : null;
      if (kind === "ask") {
        return refused ? { refused } : { network: this.env.NETWORK_ID, signer: this.env.SIGNER, member: login.member,
          account: login.name, name: text(answer.data) || null };
      }
      // Whoever saw an older roster gets the newest, to ask again.
      return { ...refused && { refused }, ...(!refused || refused === "stale") && { roster: newest.toBase64() } };
    });
  }
}
