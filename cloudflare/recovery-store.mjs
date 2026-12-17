import { isId } from "./proof.mjs";
import { step } from "./recovery-policy.mjs";
import { verifyNotice } from "./recovery-proof.mjs";

/**
 * One instance per SQLite Durable Object. Route all events for a network
 * account here. apply(event) takes only the verified facts documented by
 * step(), including trusted service time. Authenticate even retries. The
 * caller verifies fresh Discord for begin, finalize and device cancellation,
 * verifies device or old-code proofs, and recomputes the binding from the
 * live roster and exact replacement. For finalize verify coverage of
 * pending(event)'s signed notice too.
 *
 * isCurrent(event) must synchronously confirm those facts are still current
 * in the same serialization domain, including the verified authority chain
 * (offline rotations as well as committed successor edges), roster and binding.
 * It guards new transitions, not retrieval of an already committed result.
 * signNotice(row, pendingSignature) must privately sign the complete notice
 * in its phase domain, never publish it. Only finalize signs the pending signature.
 *
 * The append-only signed notices serve as policy rows, authority transitions
 * and outbox. Acknowledgement never removes a result. apply returns null on
 * rejection, or { id, row, signature } for the requested phase after commit.
 * When applying a coordinated request, also supply the independent service
 * pin and verified client signatures. Signing/storage failures throw.
 * A retry is a receipt, not a new transition.
 */
export class RecoveryStore {
  #signing = new Map();

  constructor(storage, signNotice, isCurrent) {
    this.storage = storage;
    this.signNotice = signNotice;
    this.isCurrent = isCurrent;
    storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS recovery_notices (
        id INTEGER PRIMARY KEY,
        network TEXT NOT NULL, account TEXT NOT NULL, authority TEXT NOT NULL,
        attempt INTEGER NOT NULL, phase TEXT NOT NULL,
        notice TEXT NOT NULL, signature TEXT NOT NULL,
        delivered INTEGER NOT NULL DEFAULT 0,
        UNIQUE (network, account, authority, attempt, phase)
      );
      CREATE INDEX IF NOT EXISTS recovery_latest
        ON recovery_notices(network, account, authority, id);
      CREATE INDEX IF NOT EXISTS recovery_outbox ON recovery_notices(id) WHERE delivered = 0;
      CREATE TABLE IF NOT EXISTS recovery_approvals (
        notice_id INTEGER PRIMARY KEY REFERENCES recovery_notices(id),
        request TEXT NOT NULL, signatures TEXT NOT NULL
      );
      CREATE TABLE IF NOT EXISTS recovery_origins (
        notice_id INTEGER PRIMARY KEY REFERENCES recovery_approvals(notice_id),
        frontier TEXT NOT NULL
      );
    `);
  }

  #get(query, ...args) {
    const record = this.storage.sql.exec(query, ...args).toArray()[0];
    if (!record) return null;
    const { id, notice, signature } = record;
    return { id, row: JSON.parse(notice), signature };
  }

  latest({ network, account, authority }) {
    return this.#get(`SELECT id, notice, signature FROM recovery_notices
      WHERE network = ? AND account = ? AND authority = ? ORDER BY id DESC LIMIT 1`,
      network, account, authority);
  }

  pending({ network, account, authority, attempt }) {
    return this.#get(`SELECT id, notice, signature FROM recovery_notices
      WHERE network = ? AND account = ? AND authority = ? AND attempt = ? AND phase = 'pending'`,
      network, account, authority, attempt);
  }

  origin(scope) {
    const notice = this.pending(scope);
    if (!notice) return null;
    const row = this.storage.sql.exec("SELECT frontier FROM recovery_origins WHERE notice_id = ?",
      notice.id).toArray()[0];
    return row ? JSON.parse(row.frontier) : null;
  }

  // Obtain the client evidence for one committed phase, including after
  // outbox delivery. A notice ID alone is not an account authorization.
  approval({ network, account, authority, attempt }, phase) {
    const record = this.storage.sql.exec(`SELECT n.notice, n.signature, a.request, a.signatures
      FROM recovery_notices AS n LEFT JOIN recovery_approvals AS a ON n.id = a.notice_id
      WHERE n.network = ? AND n.account = ? AND n.authority = ? AND n.attempt = ? AND n.phase = ?`,
      network, account, authority, attempt, phase).toArray()[0];
    if (!record) return null;
    if (!record.request || !record.signatures) throw new Error("Missing recovery approval");
    return {
      notice: { row: JSON.parse(record.notice), signature: record.signature },
      request: JSON.parse(record.request), signatures: JSON.parse(record.signatures),
    };
  }

  // A durable edge from this authority, not a claim about the tip of the chain.
  successor(scope) {
    const row = this.latest(scope)?.row;
    if (row?.phase === "finalized") return row.replacement;
    if (row?.phase === "superseded") return row.successor;
    return null;
  }

  // One fan-out item per transition. Consumers can deduplicate by id.
  nextNotification() {
    return this.#get(`SELECT id, notice, signature FROM recovery_notices
      WHERE delivered = 0 ORDER BY id LIMIT 1`);
  }

  acknowledge(id) {
    this.storage.sql.exec("UPDATE recovery_notices SET delivered = 1 WHERE id = ?", id);
  }

  async apply(facts) {
    const event = Object.freeze({ ...facts });
    if (!isId(event.network) || !isId(event.account) || !isId(event.authority)) return null;
    const previous = this.latest(event);
    const decision = step(previous?.row ?? null, event);
    if (!decision) return null;
    if (!decision.notice) return event.kind === "begin" ? this.pending(event) : previous;
    if (this.isCurrent(event) !== true) return null;

    // Coalesce concurrent copies of the same verified operation, even when
    // their service timestamps differ. Never queue cancellation behind finalize.
    const row = Object.freeze(decision.notice);
    const { started, eligible, changed, ...intent } = row;
    const key = JSON.stringify(intent);
    if (this.#signing.has(key)) return this.#signing.get(key);
    const operation = this.#commit(event, previous, row);
    this.#signing.set(key, operation);
    try {
      return await operation;
    } finally {
      this.#signing.delete(key);
    }
  }

  async #commit(event, previous, row) {
    const pendingSignature = row.phase === "finalized" ? previous.signature : undefined;
    const signature = await this.signNotice(row, pendingSignature);
    if (typeof signature !== "string" || !/^[0-9a-f]{128}$/.test(signature)) {
      throw new Error("Invalid recovery notice signature");
    }
    if (event.request) {
      // A signer configuration error must not spend the authority or
      // enqueue a notice no other device can verify.
      await verifyNotice(event.request, { row, signature }, event.service, pendingSignature);
    }
    return this.storage.transactionSync(() => {
      // Compare the exact predecessor, not just phase or changed: a cancel
      // and a new begin can both have committed in the same millisecond.
      if (this.latest(event)?.id !== previous?.id || this.isCurrent(event) !== true) return null;
      const notice = this.#get(`INSERT INTO recovery_notices
        (network, account, authority, attempt, phase, notice, signature)
        VALUES (?, ?, ?, ?, ?, ?, ?) RETURNING id, notice, signature`,
        row.network, row.account, row.authority, row.attempt, row.phase, JSON.stringify(row), signature);
      if (event.signatures) {
        this.storage.sql.exec(`INSERT INTO recovery_approvals (notice_id, request, signatures)
          VALUES (?, ?, ?)`, notice.id, JSON.stringify(event.request), JSON.stringify(event.signatures));
        if (event.kind === "begin" && event.origin) {
          this.storage.sql.exec("INSERT INTO recovery_origins(notice_id, frontier) VALUES (?, ?)",
            notice.id, JSON.stringify(event.origin));
        }
      }
      return notice;
    });
  }
}
