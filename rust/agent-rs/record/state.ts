// `GET /__replay/state`: what a group's requests left behind, for cases that write. The HOME
// tree (each file's mode and SHA-256, each link's target) and every library table's rows, with
// HOME, ULIDs, ISO timestamps and epoch milliseconds blanked and each list sorted, so the
// recording does not depend on ids or the clock. A UTF-8 file is hashed after the same blanking
// (a registry records when it was written), a hash of its raw bytes in a row is swapped for that
// one, and a UTF-8 blob is blanked before it is printed as hex. A plugin registry row's
// generated_hash covers the registry record HarnessTap generated, `lastUpdated` included, so it
// reads [CLOCK]. tests/replay.rs builds the same text from the Rust run.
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

const sha256 = (bytes: Uint8Array) => createHash("sha256").update(bytes).digest("hex");
const UTF8 = new TextDecoder("utf-8", { fatal: true });

function blankBytes(bytes: Uint8Array, home: string): Uint8Array {
  let text: string;
  try {
    text = UTF8.decode(bytes);
  } catch {
    return bytes;
  }
  return Buffer.from(blank(text, home));
}

function walk(
  root: string,
  relative: string,
  out: string[],
  hashes: Map<string, string>,
  home: string,
): void {
  for (const name of readdirSync(join(root, relative))) {
    const path = relative ? `${relative}/${name}` : name;
    if (!relative && (SKIP_TOP.has(name) || name.startsWith(".ht-order-probe-"))) continue;
    if (SKIP_FILE.test(path)) continue;
    const full = join(root, path);
    const stat = lstatSync(full);
    if (stat.isSymbolicLink()) out.push(`l ${path} -> ${readlinkSync(full)}`);
    else if (stat.isDirectory()) {
      out.push(`d ${path}`);
      walk(root, path, out, hashes, home);
    } else {
      const bytes = readFileSync(full);
      const raw = sha256(bytes);
      const sha = sha256(blankBytes(bytes, home));
      if (sha !== raw) hashes.set(raw, sha);
      out.push(`f ${path} ${(stat.mode & 0o777).toString(8)} ${sha}`);
    }
  }
}

function cell(value: unknown, home: string): unknown {
  if (value instanceof Uint8Array) return Buffer.from(blankBytes(value, home)).toString("hex");
  return value;
}

const REGISTRY = /(?:^|\/)plugins\/(?:installed_plugins|known_marketplaces|installed)\.json$/;

function clockFree(columns: string[], row: unknown[]): unknown[] {
  const path = row[columns.indexOf("path")];
  const hash = columns.indexOf("generated_hash");
  if (hash < 0 || typeof path !== "string" || !REGISTRY.test(path)) return row;
  return row.map((value, i) => (i === hash ? "[CLOCK]" : value));
}

function swapHashes(text: string, hashes: Map<string, string>): string {
  return text.replace(/[0-9a-f]{64}/g, (hex) => hashes.get(hex) ?? hex);
}

export function replayState(home: string, projects?: string): string {
  const files: string[] = [];
  const hashes = new Map<string, string>();
  walk(home, "", files, hashes, home);
  // `?projects`: the group's project folders too (outside HOME), listed the same way.
  const projectFiles: string[] = [];
  if (projects) walk(projects, "", projectFiles, hashes, home);
  // Not read-only: a WAL library whose last writer closed it cannot be opened that way on macOS.
  const db = new Database(join(home, ".harnesstap/harnesstap.db"), { readwrite: true });
  const tables = db
    .query("SELECT name FROM sqlite_master WHERE type = 'table' AND name NOT LIKE 'sqlite_%'")
    .all()
    .map((row) => (row as { name: string }).name)
    .sort(byBytes);
  const rows: Record<string, string[]> = {};
  for (const table of tables) {
    // The boot's profile links: which resource gets which position follows the random ids.
    if (table === "plugin_resources") continue;
    const query = db.query(`SELECT * FROM "${table}"`);
    rows[table] = query
      .values()
      .map((row) => clockFree(query.columnNames, row))
      .map((row) => blank(swapHashes(JSON.stringify(row.map((v) => cell(v, home))), hashes), home))
      .sort(byBytes);
  }
  db.close();
  const state: Record<string, unknown> = {
    db: rows,
    home: files.map((line) => blank(line, home)).sort(byBytes),
  };
  if (projects) state.projects = projectFiles.map((line) => blank(line, home)).sort(byBytes);
  return `${JSON.stringify(state, null, 2)}\n`;
}
