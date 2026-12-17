import { globSync, readFileSync } from "node:fs";

const root = new URL("../migrations/", import.meta.url);
export const migrations = globSync("*.sql", { cwd: root }).sort()
  .map(path => readFileSync(new URL(path, root), "utf8"));
export const recoverySchema = globSync("../recovery-migrations/*.sql", { cwd: root }).sort()
  .map(path => readFileSync(new URL(path, root), "utf8")).join("\n");
export const recoveryMigrations = [...migrations, recoverySchema];
