export const lifetime = 10 * 60 * 1000;
export const codeLifetime = 2 * 60 * 1000;
const allocationSeconds = 300;
const sharedAllocations = 12288;
const reservedAllocations = 2048;
const noCode = { digest: null, remaining: null, deadline: null, confirmation: null };

function pending(attempt, endpoint, ticket, now) {
  return {
    attempt, endpoint, ticket, expires: now + lifetime,
    phase: "pending", account_id: null, ...noCode,
  };
}

// Return the same row for a read/idempotent retry, null for a stale event.
// Random values and time are inputs.
export function step(row, event) {
  if (row?.expires != null && row.expires <= event.now) row = null;
  if (event.kind === "begin") {
    if (row && row.endpoint !== event.endpoint) return null;
    if (row) return row;
    return pending(event.attempt, event.endpoint, event.ticket, event.now);
  }
  if (!row || row.phase === "registered") return null;
  if (event.kind === "confirm") {
    if (row.ticket !== event.ticket || (row.phase === "code" && event.now < row.deadline)) return null;
    return {
      ...row, phase: "code", account_id: event.account_id, digest: event.digest,
      confirmation: event.confirmation,
      remaining: 5, deadline: Math.min(row.expires, event.now + codeLifetime),
    };
  }
  if (event.kind === "finish") {
    if (row.phase !== "code" || row.attempt !== event.attempt || row.endpoint !== event.endpoint
        || row.deadline <= event.now) return null;
    if (row.digest !== event.digest) {
      return row.remaining > 1
        ? { ...row, remaining: row.remaining - 1 }
        : { ...row, ...noCode, phase: "retry", account_id: null };
    }
    return { ...row, ...noCode, ticket: null, phase: "registered", expires: null };
  }
  return null;
}

// A single SQLite-backed Durable Object owns attempts and endpoints. Several
// independently confirmed endpoints may belong to one Lalia account.
// No transaction spans an await.
export class Registry {
  // Only live continuations need invalidation: on eviction none survive.
  #issuing = new Set();

  async issue(account, authorize, event) {
    const issuance = { account };
    this.#issuing.add(issuance);
    try {
      if (!await authorize() || !this.#issuing.has(issuance)) return "sign_in_again";
      return this.confirm(event());
    } finally {
      this.#issuing.delete(issuance);
    }
  }

  constructor(storage) {
    this.storage = storage;
    storage.sql.exec(`
      CREATE TABLE IF NOT EXISTS attempts (
        attempt TEXT PRIMARY KEY, endpoint TEXT NOT NULL UNIQUE,
        phase TEXT NOT NULL, expires INTEGER,
        ticket TEXT UNIQUE, account_id TEXT,
        digest TEXT, remaining INTEGER, deadline INTEGER, confirmation TEXT
      );
      CREATE INDEX IF NOT EXISTS expiry ON attempts(expires);
      CREATE INDEX IF NOT EXISTS code_expiry ON attempts(deadline);
      CREATE INDEX IF NOT EXISTS owner ON attempts(account_id, phase, endpoint);
      CREATE TABLE IF NOT EXISTS limits (
        key TEXT PRIMARY KEY, used INTEGER NOT NULL, expires INTEGER NOT NULL
      );
      CREATE INDEX IF NOT EXISTS limit_expiry ON limits(expires);
      CREATE TABLE IF NOT EXISTS daily_allocations (
        id INTEGER PRIMARY KEY CHECK (id = 1), used INTEGER NOT NULL, expires INTEGER NOT NULL
      );
    `);
    if (!storage.sql.exec("PRAGMA table_info(attempts)").toArray().some(c => c.name === "confirmation")) {
      storage.sql.exec("ALTER TABLE attempts ADD COLUMN confirmation TEXT");
      // A device must request a new code if its old code has no revocation ID.
      storage.sql.exec(`UPDATE attempts SET phase = 'retry', account_id = NULL, digest = NULL,
        remaining = NULL, deadline = NULL WHERE phase = 'code'`);
    }
  }

  get(query, ...args) {
    return this.storage.sql.exec(query, ...args).toArray()[0];
  }

  pruneLimits(now, batch) {
    this.storage.sql.exec(`
      DELETE FROM limits WHERE rowid IN (
        SELECT rowid FROM limits WHERE expires <= ? ORDER BY expires LIMIT ?
      )
    `, now, batch);
  }

  pruneAttempts(now) {
    this.storage.sql.exec("DELETE FROM attempts WHERE expires <= ?", now);
    this.storage.sql.exec(`
      UPDATE attempts SET phase = 'retry', account_id = NULL,
        digest = NULL, remaining = NULL, deadline = NULL, confirmation = NULL WHERE deadline <= ?
    `, now);
  }

  async schedule() {
    const due = await this.storage.getAlarm();
    const { next } = this.get(`
      SELECT min(expiry) AS next FROM (
        SELECT min(expires) AS expiry FROM attempts
        UNION ALL SELECT min(deadline) FROM attempts
        UNION ALL SELECT min(expires) FROM limits
      )
    `);
    if (next != null && next !== due) await this.storage.setAlarm(next);
  }

  alarm(now) {
    this.storage.transactionSync(() => {
      this.pruneAttempts(now);
      this.pruneLimits(now, 1024);
    });
    // An overdue minimum re-arms the alarm until the backlog drains.
    return this.schedule();
  }

  // The short origin ceiling bounds admissions across all networks.
  charge(short, daily, now) {
    return this.storage.transactionSync(() => {
      // Check the longest windows first. Expiry is exact even when cleanup
      // is behind, and a refusal must not start or spend any window.
      const fresh = [];
      const active = new Map();
      let allocations = 0;
      for (const bucket of [...daily, ...short]) {
        const row = this.get("SELECT used, expires FROM limits WHERE key = ? AND expires > ?", bucket.key, now);
        if (row?.used >= bucket.count) return bucket.seconds;
        if (row) active.set(bucket.key, row);
        else {
          fresh.push(bucket);
          if (bucket.seconds === 86400) allocations++;
        }
      }
      // One fixed-size counter per origin, independent of the HMAC key.
      // Limit growth without denying requests that reuse live daily keys.
      if (allocations) {
        const budget = this.get("SELECT used, expires FROM daily_allocations WHERE expires > ?", now);
        const used = (budget?.used ?? 0) + allocations;
        const expires = budget?.expires ?? now + allocationSeconds * 1000;
        if (used > sharedAllocations) {
          // Only the username may be new. Each network (including the /48)
          // must have been active before this allocation window opened.
          const start = expires - allocationSeconds * 1000;
          const established = daily[0].scope === "username" && daily.slice(1).every(({ key, seconds }) => {
            const row = active.get(key);
            return row && row.expires - seconds * 1000 < start;
          });
          if (!established || used > sharedAllocations + reservedAllocations) return allocationSeconds;
        }
        this.storage.sql.exec(`
          INSERT INTO daily_allocations (id, used, expires) VALUES (1, ?, ?)
          ON CONFLICT(id) DO UPDATE SET used = excluded.used, expires = excluded.expires
        `, used, expires);
      }
      // Reclaim more than the maximum nine keys one admission can add.
      this.pruneLimits(now, 64);
      for (const key of active.keys()) {
        this.storage.sql.exec("UPDATE limits SET used = used + 1 WHERE key = ?", key);
      }
      for (const { key, seconds } of fresh) {
        this.storage.sql.exec(`
          INSERT INTO limits (key, used, expires) VALUES (?, 1, ?)
          ON CONFLICT(key) DO UPDATE SET used = 1, expires = excluded.expires
        `, key, now + seconds * 1000);
      }
      return 0;
    });
  }

  save(row) {
    this.storage.sql.exec(`
      INSERT INTO attempts (attempt, endpoint, phase, expires, ticket, account_id, digest, remaining, deadline, confirmation)
      VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?)
      ON CONFLICT(attempt) DO UPDATE SET
        phase = excluded.phase, expires = excluded.expires, ticket = excluded.ticket,
        account_id = excluded.account_id, digest = excluded.digest,
        remaining = excluded.remaining, deadline = excluded.deadline, confirmation = excluded.confirmation
      WHERE attempts.phase != 'registered' AND attempts.endpoint = excluded.endpoint
    `, row.attempt, row.endpoint, row.phase, row.expires, row.ticket,
    row.account_id, row.digest, row.remaining, row.deadline, row.confirmation);
  }

  lookupCode({ attempt, endpoint, now }) {
    return this.get(`SELECT account_id, confirmation FROM attempts WHERE attempt = ? AND endpoint = ?
      AND phase = 'code' AND deadline > ?`, attempt, endpoint, now);
  }

  pending(account, now) {
    return this.storage.sql.exec(`SELECT endpoint, confirmation, deadline FROM attempts
      WHERE account_id = ? AND phase = 'code' AND deadline > ? ORDER BY endpoint`, account, now).toArray();
  }

  cancelCode(account, endpoint, confirmation, now) {
    return !!this.get(`UPDATE attempts SET phase = 'retry', account_id = NULL, digest = NULL,
      remaining = NULL, deadline = NULL, confirmation = NULL
      WHERE account_id = ? AND endpoint = ? AND phase = 'code' AND confirmation = ? AND deadline > ?
      RETURNING endpoint`, account, endpoint, confirmation, now);
  }

  cancelAccount(account) {
    for (const issuance of this.#issuing) {
      if (issuance.account === account) this.#issuing.delete(issuance);
    }
    this.storage.sql.exec(`UPDATE attempts SET phase = 'retry', account_id = NULL, digest = NULL,
      remaining = NULL, deadline = NULL, confirmation = NULL
      WHERE account_id = ? AND phase = 'code'`, account);
  }

  device(event) {
    return this.storage.transactionSync(() => {
      this.pruneAttempts(event.now);
      const byId = this.get("SELECT * FROM attempts WHERE attempt = ?", event.attempt);
      if (byId && byId.endpoint !== event.endpoint) return { error: "attempt_taken" };
      const row = byId ?? this.get("SELECT * FROM attempts WHERE endpoint = ?", event.endpoint);
      if (row?.phase === "registered") {
        // A retry acknowledges the durable result; the code itself is gone.
        if (event.kind === "finish" && !byId) return { error: "unknown_attempt" };
        return { status: "registered", account_id: row.account_id };
      }
      if (row && !byId) return { error: "attempt_in_progress" };
      if (!row && event.kind !== "begin") return { error: "unknown_attempt" };
      if (event.kind === "finish") {
        if (row.phase !== "code") return { error: "code_unavailable" };
        const next = step(row, event);
        this.save(next);
        if (next.phase === "code") return { error: "invalid_code" };
        if (next.phase === "retry") return { error: "code_exhausted" };
        return { status: "registered", account_id: next.account_id };
      }
      if (event.kind === "status") {
        if (row.phase === "code") return { status: "code_required" };
        return { status: row.phase === "retry" ? "retry" : "pending" };
      }
      if (!row && this.get("SELECT count(*) AS n FROM attempts WHERE expires IS NOT NULL").n >= 4096) {
        return { error: "overloaded" };
      }
      const next = step(row, event);
      if (next !== row) this.save(next);
      return { status: "pending", ticket: next.ticket };
    });
  }

  lookup(ticket, now) {
    return this.get(
      "SELECT attempt, endpoint FROM attempts WHERE ticket = ? AND expires > ?", ticket, now,
    );
  }

  endpoints(account) {
    return this.storage.sql.exec(`
      SELECT endpoint FROM attempts WHERE account_id = ? AND phase = 'registered' ORDER BY endpoint
    `, account).toArray().map(row => row.endpoint);
  }

  // A removal or new registration can cross the account read. Bind
  // permission to the same registered owner and attempt, not just the
  // endpoint. The one-time confirmation is gone at registration.
  async relayAllowed(endpoint, active) {
    const current = () => this.get(`SELECT account_id, attempt FROM attempts
      WHERE endpoint = ? AND phase = 'registered'`, endpoint);
    const prior = current();
    if (!prior?.account_id || !await active(prior.account_id)) return false;
    const next = current();
    return next?.account_id === prior.account_id && next.attempt === prior.attempt;
  }

  remove(account, endpoint) {
    return !!this.get(`
      DELETE FROM attempts WHERE account_id = ? AND endpoint = ? AND phase = 'registered'
      RETURNING endpoint
    `, account, endpoint);
  }

  confirm(event) {
    return this.storage.transactionSync(() => {
      const row = this.get("SELECT * FROM attempts WHERE ticket = ? AND expires > ?", event.ticket, event.now);
      if (!row) return "invalid_ticket";
      const next = step(row, event);
      if (!next) return "code_active";
      this.save(next);
      return null;
    });
  }
}
