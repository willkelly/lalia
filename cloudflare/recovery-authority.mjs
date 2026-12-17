import { isId } from "./proof.mjs";
import { applyOperation, approvalEvidence } from "./recovery-coordinator.mjs";
import {
  applyDiscordOperation, deviceLogin, indexDirectory, knownEnrollment, matchesEnrollment, sign,
} from "./recovery-enrollment.mjs";
import {
  signNotice, statusChallenge, verifyDirectoryRead, verifyNotice, verifyReadChallenge, verifyStatusRead,
} from "./recovery-proof.mjs";
import { RecoveryStore } from "./recovery-store.mjs";
import { MoreRecoveryChecks } from "./recovery-wasm.mjs";

const maxWatches = 64;

// Only a reserved upload may persist partial checks. In particular, an
// operation that hasn't passed its login gate gets no staging space.
function checkpoints(storage, progress) {
  const { sql } = storage;
  const reserved = progress === "upload";
  const save = (slot, data) => {
    const size = 512 * 1024;
    sql.exec("DELETE FROM recovery_check_chunks WHERE slot = ?", slot);
    for (let at = 0; at < data.byteLength; at += size) {
      sql.exec("INSERT INTO recovery_check_chunks(slot, part, data) VALUES (?, ?, ?)",
        slot, at / size, data.slice(at, at + size));
    }
  };
  let verified;
  return {
    reserved,
    load() {
      return sql.exec("SELECT data FROM recovery_check_chunks WHERE slot IN ('active', ?) ORDER BY slot, part",
        reserved ? "upload" : "active").toArray().map(({ data }) => data);
    },
    stage(data) {
      if (reserved) storage.transactionSync(() => save("upload", data));
    },
    complete(data) { verified = data; },
    commit() {
      if (!verified) return;
      save("active", verified);
    },
  };
}

// One instance per account Durable Object. certify runs the service's own
// roster verifier (backend/core/.../replacement/certification.rs), never
// code or assertions supplied by the connecting client. The offline test
// adapter invokes the native build.
export class RecoveryAuthority {
  #storage;
  #service;
  #privateKey;
  #db;
  #certify;
  #store;
  #challenge;
  #upload;
  #watchers = new Map();
  #directories = new Map();

  constructor({ storage, db, service, privateKey, certify }) {
    if (!isId(service) || typeof certify !== "function") throw new TypeError("Missing recovery verifier");
    this.#storage = storage;
    this.#db = db;
    this.#service = service;
    this.#privateKey = privateKey;
    this.#certify = certify;
    this.#challenge = (now, upload) => statusChallenge(service, privateKey, now, upload);
    storage.sql.exec(`CREATE TABLE IF NOT EXISTS recovery_views (
      network TEXT NOT NULL, account TEXT NOT NULL,
      tip TEXT NOT NULL, frontier TEXT NOT NULL,
      PRIMARY KEY(network, account)
    );
    CREATE TABLE IF NOT EXISTS recovery_directories (
      network TEXT NOT NULL, account TEXT NOT NULL, part INTEGER NOT NULL,
      data BLOB NOT NULL, PRIMARY KEY(network, account, part)
    );
    CREATE TABLE IF NOT EXISTS recovery_check_chunks (
       slot TEXT NOT NULL CHECK(slot IN ('upload','active')), part INTEGER NOT NULL,
      data BLOB NOT NULL CHECK(length(data) BETWEEN 32 AND 524288 AND length(data) % 32 = 0),
      PRIMARY KEY(slot, part)
    );
    CREATE TABLE IF NOT EXISTS recovery_upload_keys (
      network TEXT NOT NULL, account TEXT NOT NULL, tip TEXT NOT NULL,
      keys TEXT NOT NULL, PRIMARY KEY(network, account)
    );
    CREATE TABLE IF NOT EXISTS recovery_upload_slot (
      id INTEGER PRIMARY KEY CHECK(id = 1), network TEXT NOT NULL, account TEXT NOT NULL
    );
    CREATE TABLE IF NOT EXISTS recovery_confirmed (
      network TEXT NOT NULL, account TEXT NOT NULL, PRIMARY KEY(network, account)
    );
    CREATE TABLE IF NOT EXISTS recovery_reads (nonce TEXT PRIMARY KEY, expires INTEGER NOT NULL);
    CREATE INDEX IF NOT EXISTS recovery_read_expiry ON recovery_reads(expires)`);
    this.#store = new RecoveryStore(storage,
      (row, pending) => signNotice(row, privateKey, pending),
      event => this.#view(event)?.tip === event.verified_tip);
  }

  #view({ network, account }) {
    return this.#storage.sql.exec("SELECT tip, frontier FROM recovery_views WHERE network = ? AND account = ?",
      network, account).toArray()[0];
  }

  // A signed first view might be an older prefix from a retired device.
  // Until the linked owner presents a verified extension (or the same tip)
  // it can fence rollbacks and support empty watches, but grants no rights.
  #confirmed({ network, account }) {
    return this.#storage.sql.exec("SELECT 1 FROM recovery_confirmed WHERE network = ? AND account = ?",
      network, account).toArray().length === 1;
  }

  // Keep the signed evidence with the rollback guard, not just a set of
  // hashes that only the last submitting member may be able to satisfy.
  // Keep each row comfortably below the Durable Object row size limit.
  #saveProof({ network, account }, { pin, directory }) {
    const { sql } = this.#storage;
    const bytes = new TextEncoder().encode(JSON.stringify({ pin, directory }));
    const size = 512 * 1024;
    sql.exec("DELETE FROM recovery_directories WHERE network = ? AND account = ?", network, account);
    for (let i = 0; i < bytes.length; i += size) {
      sql.exec("INSERT INTO recovery_directories(network, account, part, data) VALUES (?, ?, ?, ?)",
        network, account, i / size, bytes.slice(i, i + size).buffer);
    }
  }

  #savedProof({ network, account }) {
    const rows = this.#storage.sql.exec(`SELECT data FROM recovery_directories
      WHERE network = ? AND account = ? ORDER BY part`, network, account).toArray();
    if (!rows.length) return null;
    const decoder = new TextDecoder("utf-8", { fatal: true });
    const text = rows.map(({ data }) => decoder.decode(data, { stream: true })).join("");
    return JSON.parse(text + decoder.decode());
  }

  // A delta is a transport shortcut only. Reconstruct the signed input
  // from our own directory, then verify every field as for a full upload.
  #expand(scope, seen, delta) {
    if (!seen || delta.base !== seen.tip || !Array.isArray(delta.changes)
        || Object.keys(delta).some(k => !["base", "changes", "frontier"].includes(k))) return null;
    const proof = this.#savedProof(scope);
    if (!proof) return null;
    proof.directory.changes = proof.directory.changes.concat(delta.changes);
    if (Object.hasOwn(delta, "frontier")) proof.frontier = delta.frontier;
    return proof;
  }

  // Persist even an actor's loss of authority. A revoked device cannot
  // roll the verifier back by subsequently submitting an older directory.
  async #verify(operation, proof, { observing = false, progress, expectedTip, first, login } = {}) {
    const scope = operation?.kind === "recover" || observing ? operation : operation?.request;
    if (!isId(scope?.network) || !isId(scope.account) || (!observing && !isId(scope.authority))) return null;
    const seen = this.#view(scope);
    if (first && seen) return null;
    if (observing && !seen && !first && !login) return null;
    // Never let a login confirm a provisional directory by reference, by
    // falling back to stored evidence, or through cancellation. The owner
    // must bring the complete signed directory from their installation.
    if (seen && !this.#confirmed(scope) && (!observing || login)
        && (!login || !proof?.pin || !proof.directory || Object.hasOwn(proof, "base")
          || (!observing && operation.kind !== "begin"))) return null;
    const saved = seen ? JSON.parse(seen.frontier) : [];
    const omitted = proof === null;
    proof = structuredClone(proof);
    if (proof && Object.hasOwn(proof, "base")) proof = this.#expand(scope, seen, proof);
    const checks = checkpoints(this.#storage, progress);
    const verify = evidence => this.#certify({ service: this.#service, saved, proof: evidence, operation }, checks);
    let view = proof && await verify(proof);
    // A verified view with null actor facts is different: it may prove
    // removal or conflicting resets. Persist it and refuse the old authority.
    if (!view && seen && operation.kind === "cancel"
        && (operation.by === "old_code" || (operation.by === "signed_in_device" && omitted))) {
      // A reader may know only the signed notice. Check the cancelling key
      // against our latest signed view, including revocations. A device
      // cancellation also requires a fresh matching Discord login.
      proof = this.#savedProof(scope);
      view = proof && await verify(proof);
    }
    if (!view || view.network !== scope.network || view.account !== scope.account
        || view.enrollment?.service !== this.#service || !isId(view.current_tip)
        || (expectedTip && expectedTip !== view.current_tip)
        || !Array.isArray(view.frontier) || !view.frontier.length) return null;
    const read = first && await this.#uploadRead(scope, view.uploaders, first.authorization, first.now);
    if (first && (!read || !await knownEnrollment(this.#db, view.enrollment))) return null;
    const confirm = login && !this.#confirmed(scope) && await matchesEnrollment(this.#db, login, view.enrollment);
    if (login && !confirm && !this.#confirmed(scope)) return null;
    const current = this.#storage.transactionSync(() => {
      const tip = this.#view(scope)?.tip;
      if (first && (tip || !this.#consume(read, first.now))) return false;
      if (tip !== view.current_tip && tip !== seen?.tip) return false;
      if (confirm) {
        this.#storage.sql.exec("INSERT OR IGNORE INTO recovery_confirmed VALUES (?, ?)", scope.network, scope.account);
      }
      if (!observing && !this.#confirmed(scope)) return false;
      if (tip === view.current_tip) return true;
      this.#saveProof(scope, proof);
      checks.commit();
      // This index filters verification work. Only the signed directory
      // can authorize a read, a replacement, or a directory change.
      this.#storage.sql.exec(`INSERT OR REPLACE INTO recovery_upload_keys
        (network, account, tip, keys) VALUES (?, ?, ?, ?)`,
      view.network, view.account, view.current_tip,
      JSON.stringify({ uploaders: view.uploaders, enrollment: view.enrollment }));
      this.#storage.sql.exec(`INSERT INTO recovery_views(network, account, tip, frontier)
        VALUES (?, ?, ?, ?) ON CONFLICT(network, account) DO UPDATE
        SET tip = excluded.tip, frontier = excluded.frontier`,
      view.network, view.account, view.current_tip, JSON.stringify(view.frontier));
      return true;
    });
    if (current && view.current_tip !== seen?.tip) {
      this.#refresh(scope);
      this.#refresh(scope, this.#directories);
    }
    if (current && login && (confirm || observing)) await indexDirectory(this.#db, view);
    return current && (observing || view.certified) ? { ...view, origin: proof.frontier } : null;
  }

  // An informed installation can fence stale requests without signing
  // a recovery operation, spending a login or knowing any pending attempt.
  // This returns no account state or notice to the submitting peer.
  async advance({ network, account }, proof) {
    try {
      const view = await this.#verify({ kind: "observe", network, account }, proof, { observing: true });
      return view !== null;
    } catch (error) {
      if (error instanceof MoreRecoveryChecks) return false;
      throw error;
    }
  }

  advanceChallenge(now) {
    return this.#challenge(now, true);
  }

  #consume({ nonce, expires }, now) {
    const { sql } = this.#storage;
    sql.exec("DELETE FROM recovery_reads WHERE expires <= ?", now);
    return sql.exec(`INSERT INTO recovery_reads(nonce, expires) VALUES (?, ?)
      ON CONFLICT DO NOTHING RETURNING nonce`, nonce, expires).toArray().length === 1;
  }

  #index({ network, account }, tip) {
    const record = this.#storage.sql.exec(`SELECT keys FROM recovery_upload_keys
      WHERE network = ? AND account = ? AND tip = ?`, network, account, tip).toArray()[0];
    return record && JSON.parse(record.keys);
  }

  async #uploadRead({ network, account }, keys, authorization, now) {
    if (!isId(keys?.authority)) return null;
    const actor = { network, account, authority: keys.authority };
    const { device } = authorization;
    if (device !== null) {
      if (!isId(device) || !isId(keys.devices?.[device])) return null;
      actor.device = device;
      actor.signer = keys.devices[device];
    }
    try {
      return await verifyStatusRead(this.#service, authorization, actor, now, true);
    } catch (error) {
      if (error instanceof TypeError) return null;
      throw error;
    }
  }

  // A small initial view can be authenticated against its own *complete*
  // projection. No partial work, signup-only authority or reservation.
  async #firstView(scope, proof, { authorization, now }) {
    if (authorization.network !== scope.network || authorization.account !== scope.account) return false;
    try {
      await verifyReadChallenge(this.#service, authorization, now, true);
    } catch (error) {
      if (error instanceof TypeError) return false;
      throw error;
    }
    try {
      const view = await this.#verify({ kind: "observe", ...scope }, proof, {
        observing: true, expectedTip: authorization.tip, first: { authorization, now },
      });
      return view !== null;
    } catch (error) {
      if (error instanceof MoreRecoveryChecks) return false;
      throw error;
    }
  }

  // Before the first view only, verify the signup and genesis independently.
  // Those facts allocate work, never admit a member or populate the view.
  async #permit(scope, proof, { authorization, login, membership, now }) {
    const { network, account } = scope;
    if (![network, account].every(isId)) return null;
    const seen = this.#view(scope)?.tip;
    if (seen) {
      if (!authorization) {
        if (!this.#confirmed(scope)) {
          const enrollment = this.#index(scope, seen)?.enrollment;
          return enrollment && await matchesEnrollment(this.#db, login, enrollment) ? { seen } : null;
        }
        const stored = await this.#owner(scope, login);
        return stored?.tip === seen ? { seen } : null;
      }
      if (!this.#confirmed(scope)) return null;
      const read = await this.#uploadRead(scope, this.#index(scope, seen)?.uploaders, authorization, now);
      return read && { seen, read, now, tip: authorization.tip };
    }
    if (authorization) return null;
    const operation = { kind: "bootstrap", network, account, membership };
    const initial = await this.#certify({ service: this.#service, saved: [], proof, operation });
    if (initial?.bootstrap?.network !== network || initial.bootstrap.account !== account
        || initial.enrollment?.service !== this.#service) return null;
    return await matchesEnrollment(this.#db, login, initial.enrollment) ? { seen } : null;
  }

  // Keep partial checks through eviction and interleaved owners only
  // within this account. Terminal refusal and completion release the slot.
  #slot(scope) {
    const { sql } = this.#storage;
    this.#storage.transactionSync(() => {
      if (scope && sql.exec(`SELECT 1 FROM recovery_upload_slot WHERE network = ? AND account = ?`,
        scope.network, scope.account).toArray().length) return;
      sql.exec("DELETE FROM recovery_check_chunks WHERE slot = 'upload'");
      sql.exec("DELETE FROM recovery_upload_slot");
      if (scope) sql.exec("INSERT INTO recovery_upload_slot VALUES (1, ?, ?)", scope.network, scope.account);
    });
  }

  // Keep at most one unfinished upload in this account object's memory.
  // No unverified directory enters durable storage. After eviction the
  // caller can send the proof again; completed crypto checks survive.
  // Continuations can only advance the view, never perform an operation.
  async advanceStep({ network, account }, proof, credentials = {}) {
    const upload = this.#upload;
    const continuing = proof && Object.hasOwn(proof, "resume");
    const scope = { network, account };
    let expected;
    if (continuing) {
      if (!upload?.token || Object.keys(proof).length !== 1 || proof.resume !== upload.token
          || network !== upload.network || account !== upload.account) return false;
      proof = JSON.parse(upload.text);
      expected = upload.expected;
    } else {
      if (!credentials.login && !this.#view(scope)) {
        if (upload || !credentials.authorization) return false;
        return this.#firstView(scope, structuredClone(proof), structuredClone(credentials));
      }
      if (!credentials.authorization && !credentials.login) {
        // An abandoned reservation must not block evidence such as a
        // revocation. Between steps, allow a single bounded delta from the
        // committed view. It cannot access or replace the upload checkpoint.
        if (upload && (!upload.token || network !== upload.network || account !== upload.account
            || !isId(proof?.base) || this.#view(scope)?.tip !== proof.base)) return false;
        return this.advance(scope, proof);
      }
      if (upload && !upload.token) return false;
      proof = structuredClone(proof);
      credentials = structuredClone(credentials);
      const permit = await this.#permit(scope, proof, credentials);
      if (!permit || this.#view(scope)?.tip !== permit.seen || this.#upload !== upload
          || (permit.read && !this.#consume(permit.read, permit.now))) return false;
      expected = permit.tip;
      this.#slot(scope);
    }
    // Reserve the slot and consume the previous token before yielding.
    // A concurrent submission cannot stage, clear or read this slot.
    const login = continuing ? upload.login : credentials.login;
    this.#upload = { network, account, expected, login, token: null, text: continuing ? upload.text : JSON.stringify(proof) };
    try {
      const result = await this.#verify({ kind: "observe", network, account }, proof,
        { observing: true, progress: "upload", expectedTip: expected, login });
      return result !== null;
    } catch (error) {
      if (!(error instanceof MoreRecoveryChecks)) throw error;
      this.#upload.token = crypto.randomUUID();
      return { resume: this.#upload.token };
    } finally {
      if (!this.#upload.token) {
        this.#upload = undefined;
        this.#slot(null);
      }
    }
  }

  // Serving the signed directory to arbitrary callers would disclose
  // membership. Require the linked owner or a current network device.
  // The receiver independently verifies and merges under its own pin.
  async #stored({ network, account }, operation, status) {
    if (!isId(network) || !isId(account)) return null;
    const scope = { network, account };
    const seen = this.#view(scope);
    const proof = seen && this.#savedProof(scope);
    if (!proof) return null;
    // Verify the current reader and the original approval in one pass.
    // Never use the historical signer's authority to admit the reader.
    const latest = status && this.#store.latest(status);
    if (latest) {
      const target = { ...status, attempt: latest.row.attempt };
      const first = this.#store.approval(target, "pending");
      const frontier = this.#store.origin(target);
      if (!first || !frontier) return null;
      proof.frontier = frontier;
      operation = { kind: "receipt", request: first.request, reader: operation };
    }
    const saved = JSON.parse(seen.frontier);
    const view = await this.#certify({ service: this.#service, saved, proof, operation },
      checkpoints(this.#storage));
    if (!view || view.network !== network || view.account !== account
        || view.current_tip !== seen.tip || view.enrollment?.service !== this.#service
        || !view.certified || this.#view(scope)?.tip !== seen.tip) return null;
    const reader = latest ? view.reader : view.certified;
    return reader && { proof, tip: seen.tip, reader, view, latest };
  }

  async #owner({ network, account }, login, status) {
    if (!isId(network) || !isId(account)) return null;
    const scope = { network, account };
    if (!this.#confirmed(scope)) return null;
    // The link is permanent; admission is not. Only replay the stored
    // directory after the cheap login check succeeds.
    const tip = this.#view(scope)?.tip;
    const enrollment = tip && this.#index(scope, tip)?.enrollment;
    if (!enrollment || !await matchesEnrollment(this.#db, login, enrollment)) return null;
    const stored = await this.#stored(scope, { kind: "catch_up", ...scope }, status);
    if (stored?.tip !== tip || stored.reader.read_directory !== true
        || !await matchesEnrollment(this.#db, login, stored.view.enrollment)
        || this.#view(scope)?.tip !== stored.tip) return null;
    return stored;
  }

  async catchUp(scope, login) {
    return (await this.#owner(scope, login))?.proof ?? null;
  }

  // Only for the native code exchange. No client-supplied directory,
  // timestamps, signing input or browser session identifiers.
  async signInDevice(packet, login) {
    const request = structuredClone(packet);
    const { network, account, tip, attempt } = request ?? {};
    if (![network, account, tip, attempt].every(isId)) return null;
    const scope = { network, account };
    const current = () => this.#view(scope)?.tip === tip && this.#confirmed(scope);
    if (!current()) return null;
    const index = this.#index(scope, tip)?.enrollment;
    if (index?.service !== this.#service) return null;
    const permit = await deviceLogin(this.#db, login, index);
    if (!permit || !current()) return null;
    const issued = Date.now();
    const expires = Math.min(permit.deadline, issued + 600000);
    if (issued >= expires) return null;
    const stored = await this.#stored(scope, { kind: "sign_in", phase: "issue", request, issued, expires });
    if (stored?.tip !== tip || stored.reader.attempt !== attempt || !current()) return null;
    const { message, prefix, device } = stored.reader;
    const signature = await sign(this.#service, this.#privateKey, Uint8Array.fromHex(message));
    if (!current() || !await permit.spend(stored.view, attempt, device, expires)
        || !current() || Date.now() >= expires) return null;
    return { receipt: prefix + signature };
  }

  // A lost reply must not require a new approval. Authenticate the reader
  // now, then reconstruct the original signer independently of today's
  // authority. Never report a pending bundle alone after cancellation.
  async status({ network, account, authority }, login) {
    const scope = { network, account, authority };
    if (!isId(authority)) return null;
    return this.#status(scope, await this.#owner(scope, login, scope));
  }

  statusChallenge(now) {
    return this.#challenge(now);
  }

  signedStatus(input, now) {
    return this.#read(input, now, false);
  }

  // A device gets a single checked status followed by an invalidation.
  // Never send a subsequent notice down a previously authorized stream:
  // the next directory could have revoked the reader. On disconnect the
  // device must use a fresh challenge to retrieve the latest durable state.
  watchStatus(input, now) {
    return this.#read(input, now, true);
  }

  // Only the public directory. Never call #status or consult notices on
  // this path: even an invalidation would disclose private activity.
  async watchDirectory(input, now) {
    const read = structuredClone(input);
    const { network, account, endpoint } = read;
    const scope = { network, account };
    if (![network, account, endpoint].every(isId) || !this.#confirmed(scope)) return null;
    const stored = await this.#stored(scope, { kind: "directory_read", ...scope, endpoint });
    if (!stored) return null;
    let ticket;
    try {
      ticket = await verifyDirectoryRead(this.#service, read, stored.reader.signer, now);
    } catch (error) {
      if (error instanceof TypeError) return null;
      throw error;
    }
    const key = `${network}:${account}:${endpoint}`;
    if (this.#directories.size >= maxWatches && !this.#directories.has(key)) return null;
    if (this.#view(scope)?.tip !== stored.tip || !this.#consume(ticket, now)) return null;
    const directory = stored.tip === read.tip ? null : stored.proof.directory;
    return this.#subscribe(scope, key, directory, this.#directories);
  }

  #refresh({ network, account }, watchers = this.#watchers) {
    for (const [key, watcher] of watchers) {
      if (watcher.network !== network || watcher.account !== account) continue;
      watchers.delete(key);
      watcher.controller.enqueue(new TextEncoder().encode('{"refresh":true}\n'));
      watcher.controller.close();
    }
  }

  #subscribe({ network, account }, key, status, watchers = this.#watchers) {
    const previous = watchers.get(key);
    if (previous) previous.controller.close();
    const entry = { network, account };
    return new ReadableStream({
      start(controller) {
        entry.controller = controller;
        controller.enqueue(new TextEncoder().encode(JSON.stringify(status) + "\n"));
        watchers.set(key, entry);
      },
      cancel() {
        if (watchers.get(key) === entry) watchers.delete(key);
      },
    });
  }

  async #read(input, now, watch) {
    const body = structuredClone(input);
    if (!body || ![body.network, body.account, body.authority].every(isId)) return null;
    const { network, account, authority, device } = body;
    if (watch && !isId(device)) return null;
    const scope = { network, account, authority };
    const provisional = !this.#confirmed(scope);
    if (provisional && !watch) return null;
    // These readers have exactly the same roster requirements as cancellation,
    // but a distinct signature domain. This path never returns a directory.
    const stored = await this.#stored(scope, {
      kind: "cancel", request: scope, by: device === null ? "old_code" : "signed_in_device", device,
    }, provisional ? undefined : scope);
    if (!stored) return null;
    let read;
    try {
      read = await verifyStatusRead(this.#service, body, stored.reader, now);
    } catch (error) {
      if (error instanceof TypeError) return null;
      throw error;
    }
    const result = provisional ? { latest: null, evidence: null } : await this.#status(scope, stored);
    if (!result || (device === null && ["finalized", "superseded"].includes(result.latest?.row.phase))) return null;
    // Reserve capacity synchronously with consuming the nonce. A refused
    // subscriber can use that same challenge for a single status read.
    const key = `${network}:${account}:${device}`;
    if (watch && this.#watchers.size >= maxWatches && !this.#watchers.has(key)) return null;
    const consumed = this.#storage.transactionSync(() => {
      if (this.#view(scope)?.tip !== stored.tip
          || this.#store.latest(scope)?.signature !== result.latest?.signature) return false;
      return this.#consume(read, now);
    });
    if (!consumed) return null;
    return watch ? this.#subscribe(scope, key, result) : result;
  }

  async #status(scope, owner) {
    if (!owner || this.#view(scope)?.tip !== owner.tip) return null;
    const { latest, view } = owner;
    if (this.#store.latest(scope)?.id !== latest?.id) return null;
    if (!latest) return { latest: null, evidence: null };
    const { row, signature } = latest;
    const target = { ...scope, attempt: row.attempt };
    const evidence = await approvalEvidence(this.#store, this.#service, target, view.certified);
    if (!evidence) return null;
    const notice = { row, signature };
    try {
      await verifyNotice(evidence.request, notice, this.#service,
        row.phase === "finalized" ? evidence.pending.signature : undefined);
    } catch (error) {
      if (error instanceof TypeError) return null;
      throw error;
    }
    if (this.#view(scope)?.tip !== owner.tip || this.#store.latest(scope)?.id !== latest.id) return null;
    return { latest: notice, evidence };
  }

  // Supply the server clock and the actual authenticated Better Auth login.
  // Only operation and proof are untrusted JSON. A recover operation names
  // the displaced authority; its successor comes from a signed reset.
  async apply(operation, proof, { now, login }) {
    operation = structuredClone(operation);
    const view = await this.#verify(operation, proof, { login });
    if (!view) return null;
    const { certified, enrollment, current_tip } = view;
    const store = {
      pending: scope => this.#store.pending(scope),
      apply: async event => {
        const before = this.#store.latest(event)?.id;
        const record = await this.#store.apply({ ...event, verified_tip: current_tip, origin: view.origin });
        if (record && record.id !== before && record.id === this.#store.latest(event)?.id) this.#refresh(event);
        return record;
      },
    };
    if (operation.kind === "recover") {
      if (Object.keys(operation).length !== 4 || !isId(certified.successor)
          || certified.authority !== operation.authority) return null;
      const prior = this.#store.latest(certified);
      if (!prior || !["pending", "superseded"].includes(prior.row.phase)) return null;
      const record = this.#store.approval(prior.row, "pending");
      if (!record) throw new Error("Missing pending recovery request");
      await verifyNotice(record.request, record.notice, this.#service);
      const result = await store.apply({
        kind: "recover", ...certified, old_code: true, now,
        request: record.request, service: this.#service,
      });
      if (!result) return null;
      const { row, signature } = result;
      await verifyNotice(record.request, { row, signature }, this.#service);
      return result;
    }
    if (operation.kind === "cancel" && operation.by === "old_code") {
      return applyOperation(store, this.#service, operation, { certified, now });
    }
    return applyDiscordOperation(store, this.#service, operation, {
      db: this.#db, login, certified, enrollment, now,
    });
  }
}
