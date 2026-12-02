import { afterEach, beforeEach, describe, expect, it } from "bun:test";
import { Database } from "bun:sqlite";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { initializeSchema } from "../../src/db/schema.ts";
import type { SqliteDatabase } from "../../src/db/types.ts";

let dir: string;

beforeEach(() => {
  dir = mkdtempSync(join(tmpdir(), "migrate45-"));
});

afterEach(() => {
  rmSync(dir, { recursive: true, force: true });
});

function open(path: string): Database {
  const db = new Database(path);
  db.exec("PRAGMA journal_mode = WAL");
  db.exec("PRAGMA busy_timeout = 5000");
  return db;
}

function columns(db: Database): string[] {
  return (db.prepare("PRAGMA table_info(resource_materializations)").all() as Array<{ name: string }>).map(
    (column) => column.name,
  );
}

function version(db: Database): number {
  return (db.prepare("SELECT version FROM schema_version").get() as { version: number }).version;
}

/** A database as v44 left it: no `managed_entries` column. */
function makeV44(path: string): void {
  const db = open(path);
  initializeSchema(db as unknown as SqliteDatabase);
  db.exec("ALTER TABLE resource_materializations DROP COLUMN managed_entries");
  db.exec("UPDATE schema_version SET version = 44");
  db.close();
}

describe("migration 45", () => {
  it("gives a new database the managed_entries column", () => {
    const db = open(join(dir, "fresh.db"));
    initializeSchema(db as unknown as SqliteDatabase);
    expect(columns(db)).toContain("managed_entries");
    expect(version(db)).toBe(45);
    db.close();
  });

  it("adds the column to a v44 database once", () => {
    const path = join(dir, "v44.db");
    makeV44(path);
    const db = open(path);
    expect(columns(db)).not.toContain("managed_entries");
    initializeSchema(db as unknown as SqliteDatabase);
    initializeSchema(db as unknown as SqliteDatabase);
    expect(columns(db).filter((name) => name === "managed_entries")).toHaveLength(1);
    expect(version(db)).toBe(45);
    db.close();
  });

  it("is safe when several processes migrate the same database at once", async () => {
    const path = join(dir, "race.db");
    makeV44(path);
    const script = join(dir, "migrate.ts");
    const schemaPath = join(import.meta.dir, "../../src/db/schema.ts");
    writeFileSync(
      script,
      [
        'import { Database } from "bun:sqlite";',
        `import { initializeSchema } from ${JSON.stringify(schemaPath)};`,
        `const db = new Database(${JSON.stringify(path)});`,
        'db.exec("PRAGMA journal_mode = WAL");',
        'db.exec("PRAGMA busy_timeout = 5000");',
        // Every process reads the version before any of them migrates.
        "await Bun.sleep(Number(process.env.START_AT) - Date.now());",
        "initializeSchema(db);",
        "db.close();",
      ].join("\n"),
    );
    const startAt = String(Date.now() + 1500);
    const runs = await Promise.all(
      Array.from({ length: 8 }, async () => {
        const child = Bun.spawn([process.execPath, script], {
          env: { ...process.env, START_AT: startAt },
          stdout: "pipe",
          stderr: "pipe",
        });
        const [err, code] = await Promise.all([new Response(child.stderr).text(), child.exited]);
        return { code, err };
      }),
    );
    expect(runs.filter((run) => run.code !== 0).map((run) => run.err)).toEqual([]);
    const db = open(path);
    expect(columns(db).filter((name) => name === "managed_entries")).toHaveLength(1);
    expect(version(db)).toBe(45);
    db.close();
  });
});
