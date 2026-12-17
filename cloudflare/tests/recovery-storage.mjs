import { DatabaseSync } from "node:sqlite";

// The synchronous subset of Durable Object storage used by RecoveryStore.
export function recoveryStorage(t) {
  const db = new DatabaseSync(":memory:");
  t.after(() => db.close());
  return {
    sql: {
      exec(query, ...args) {
        if (/^\s*CREATE/.test(query)) return db.exec(query);
        const rows = db.prepare(query).all(...args);
        return { toArray: () => rows };
      },
    },
    transactionSync(fn) {
      db.exec("BEGIN");
      try {
        const value = fn();
        if (this.failCommit) throw new Error("commit failed");
        db.exec("COMMIT");
        return value;
      } catch (error) {
        db.exec("ROLLBACK");
        throw error;
      }
    },
  };
}
