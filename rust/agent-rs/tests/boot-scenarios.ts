// The HOMEs tests/make-boot-fixtures.ts boots the original on, and the dump both sides compare.
// The fixture keeps each scenario's files, so tests/boot_fixtures.rs boots the same HOMEs.
import { Database } from "bun:sqlite";
import { existsSync, mkdirSync, readdirSync, readFileSync, statSync, writeFileSync } from "node:fs";
import { dirname, join, relative } from "node:path";

/** What changes after one boot and before the next: files under HOME and SQL on the library. */
export interface BootStep {
  files?: Record<string, string>;
  sql?: string[];
}

export interface BootScenario {
  files: Record<string, string>;
  /** One step per boot after the first. */
  between?: BootStep[];
}

const skill = (name: string, description: string) =>
  `---\nname: ${name}\ndescription: ${description}\n---\n\n# ${name}\n\nDo the ${name} thing.\n`;

export const scenarios: Record<string, BootScenario> = {
  fresh: { files: {} },
  "fresh-twice": { files: {}, between: [{}] },
  "home-harnesses": {
    between: [{}],
    files: {
      ".claude/skills/review/SKILL.md": skill("review", "Review a change"),
      ".claude/skills/review/notes.md": "extra\n",
      ".claude/agents/helper.md": "---\nname: helper\ndescription: Helps\n---\nHelp out.\n",
      ".claude/commands/hello.md": "Say hello.\n",
      ".claude/CLAUDE.md": "# Rules\n\nBe brief.\n",
      ".claude/settings.json": "{\n  \"permissions\": { \"allow\": [\"Bash(ls)\"] }\n}\n",
      ".cursor/mcp.json": "{\"mcpServers\":{\"fs\":{\"command\":\"npx\",\"args\":[\"-y\",\"fs-server\"]}}}\n",
      ".cursor/skills/lint/SKILL.md": skill("lint", "Lint files"),
      ".codex/AGENTS.md": "# Codex\n\nUse tests.\n",
      ".gemini/GEMINI.md": "Gemini rules.\n",
    },
  },
  "pointers-set": {
    files: {
      ".harnesstap/active-environment.json": "{\n  \"name\": \"work\"\n}\n",
      ".harnesstap/active-profile.json": "{\n  \"name\": \"empty\"\n}\n",
      ".claude/skills/one/SKILL.md": skill("one", "First"),
    },
  },
  "other-profile": {
    files: {},
    between: [{ sql: ["UPDATE plugins SET name = 'work' WHERE name = 'global default'"] }],
  },
  "new-resource-after-seed": {
    files: { ".claude/skills/one/SKILL.md": skill("one", "First") },
    between: [{ files: { ".claude/skills/two/SKILL.md": skill("two", "Second") } }],
  },
  "pointer-cleared": {
    files: {},
    between: [{ files: { ".harnesstap/active-profile.json": "{\n  \"name\": \" empty \"\n}\n" } }],
  },
  "pointer-elsewhere": {
    files: {},
    between: [{ files: { ".harnesstap/active-profile.json": "{\n  \"name\": \"work\"\n}\n" } }],
  },
  "pointers-blank": {
    files: {
      ".harnesstap/active-environment.json": "{\"name\":\"\"}",
      ".harnesstap/active-profile.json": "not json",
    },
  },
};

const ULID = /\b[0-9A-HJKMNP-TV-Z]{26}\b/g;
const TIMESTAMP = /\d{4}-\d{2}-\d{2}[T ]\d{2}:\d{2}:\d{2}(?:\.\d+)?Z?/g;

export function normalize(text: string, home: string): string {
  return text.split(home).join("<HOME>").replace(ULID, "<id>").replace(TIMESTAMP, "<ts>");
}

function walk(root: string, dir: string, out: string[]): void {
  for (const name of readdirSync(dir).sort()) {
    const path = join(dir, name);
    if (statSync(path).isDirectory()) {
      walk(root, path, out);
    } else {
      out.push(relative(root, path));
    }
  }
}

/** The rows of every table (sorted, normalized) and the files under ~/.harnesstap. */
export function dumpHome(home: string): unknown {
  const dir = join(home, ".harnesstap");
  const files: string[] = [];
  if (existsSync(dir)) walk(dir, dir, files);
  const texts: Record<string, string> = {};
  for (const file of files) {
    if (file.endsWith(".json")) texts[file] = normalize(readFileSync(join(dir, file), "utf8"), home);
  }
  const tables: Record<string, string[]> = {};
  const dbPath = join(dir, "harnesstap.db");
  if (existsSync(dbPath)) {
    const db = new Database(dbPath, { readonly: true });
    const names = db
      .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
      .all() as Array<{ name: string }>;
    for (const { name } of names) {
      // Attachment order follows `ORDER BY updated_at DESC` over rows written in the same
      // millisecond, so it changes from run to run of the original: compared as a set.
      tables[name] = (db.prepare(`SELECT * FROM "${name}"`).all() as unknown[])
        .map((row) => normalize(JSON.stringify(row), home))
        .map((row) => (name === "plugin_resources" ? row.replace(/"order":\d+/, '"order":"<n>"') : row))
        .sort();
    }
    db.close();
  }
  return {
    files: files.filter((f) => !/^harnesstap\.db(-wal|-shm|-journal)?$/.test(f)),
    texts,
    tables,
  };
}

/** Writes a step's files under `home` and runs its SQL on the library. */
export function applyStep(home: string, step: BootStep): void {
  for (const [path, text] of Object.entries(step.files ?? {})) {
    mkdirSync(dirname(join(home, path)), { recursive: true });
    writeFileSync(join(home, path), text);
  }
  if (step.sql?.length) {
    const db = new Database(join(home, ".harnesstap", "harnesstap.db"));
    for (const statement of step.sql) db.exec(statement);
    db.close();
  }
}
