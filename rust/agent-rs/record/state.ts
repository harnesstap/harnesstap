// `GET /__replay/state`: what a group's requests left behind, for cases that write. The HOME
// tree (each file's mode and SHA-256, each link's target) and every library table's rows, with
// ULIDs, ISO timestamps and epoch milliseconds blanked and each list sorted, so the recording
// does not depend on ids or the clock. tests/replay.rs builds the same text from the Rust run.
import { createHash } from "node:crypto";
import { lstatSync, readdirSync, readFileSync, readlinkSync } from "node:fs";
import { join } from "node:path";
import { Database } from "bun:sqlite";

export const STATE_PATH = "/__replay/state";

const SKIP_TOP = new Set([".cache", ".bun"]);
// The library itself (read as rows) and the files only a listening server writes.
const SKIP_FILE = /^\.harnesstap\/(?:harnesstap\.db(?:-wal|-shm|-journal)?|agent-port|agent-token)$/;

function blank(text: string, home: string): string {
  return text
    .replaceAll(home, "[HOME]")
    .replace(/\b[0-9A-HJKMNP-TV-Z]{26}\b/g, "[ULID]")
    .replace(/\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?/g, "[TS]")
    .replace(/\b1[6-9]\d{11}\b/g, "[MS]");
}

const byBytes = (a: string, b: string) => Buffer.compare(Buffer.from(a), Buffer.from(b));

function walk(home: string, relative: string, out: string[]): void {
  for (const name of readdirSync(join(home, relative))) {
    const path = relative ? `${relative}/${name}` : name;
    if (!relative && (SKIP_TOP.has(name) || name.startsWith(".ht-order-probe-"))) continue;
    if (SKIP_FILE.test(path)) continue;
    const full = join(home, path);
    const stat = lstatSync(full);
    if (stat.isSymbolicLink()) out.push(`l ${path} -> ${readlinkSync(full)}`);
    else if (stat.isDirectory()) {
      out.push(`d ${path}`);
      walk(home, path, out);
    } else {
      const sha = createHash("sha256").update(readFileSync(full)).digest("hex");
      out.push(`f ${path} ${(stat.mode & 0o777).toString(8)} ${sha}`);
    }
  }
}

function cell(value: unknown): unknown {
  if (value instanceof Uint8Array) return Buffer.from(value).toString("hex");
  return value;
}

export function replayState(home: string): string {
  const files: string[] = [];
  walk(home, "", files);
  const db = new Database(join(home, ".harnesstap/harnesstap.db"), { readonly: true });
  const tables = db
    .query("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
    .all()
    .map((row) => (row as { name: string }).name)
    .sort(byBytes);
  const rows: Record<string, string[]> = {};
  for (const table of tables) {
    // The boot's profile links: which resource gets which position follows the random ids.
    if (table === "plugin_resources") continue;
    rows[table] = db
      .query(`SELECT * FROM "${table}"`)
      .values()
      .map((row) => blank(JSON.stringify(row.map(cell)), home))
      .sort(byBytes);
  }
  db.close();
  return `${JSON.stringify({ db: rows, home: files.map((line) => blank(line, home)).sort(byBytes) }, null, 2)}\n`;
}
