import {
  applyEdits,
  modify,
  parse as parseJsonc,
  type FormattingOptions,
  type JSONPath,
  type ParseError,
} from "jsonc-parser";
import { parse as parseToml, stringify as stringifyToml } from "smol-toml";
import type { ManagedKeyShape, SurfaceWarning } from "../types.js";

export function ensureTrailingNewline(text: string): string {
  if (text.length === 0 || text.endsWith("\n")) {
    return text;
  }
  return `${text}\n`;
}

export function canonicalJson(value: unknown): string {
  if (value === null || typeof value !== "object") {
    return JSON.stringify(value);
  }
  if (Array.isArray(value)) {
    return `[${value.map((entry) => canonicalJson(entry)).join(",")}]`;
  }
  const record = value as Record<string, unknown>;
  return `{${Object.keys(record)
    .sort()
    .map((key) => `${JSON.stringify(key)}:${canonicalJson(record[key])}`)
    .join(",")}}`;
}

/**
 * The keys an overlay writes: every top-level key, and under each of
 * `mergeObjectKeys` each entry with the keys it writes in that entry.
 */
export function managedKeyShape(
  overlay: Record<string, unknown>,
  mergeObjectKeys: readonly string[] = [],
): ManagedKeyShape {
  const shape: ManagedKeyShape = {};
  for (const [key, value] of Object.entries(overlay)) {
    if (!mergeObjectKeys.includes(key) || !isRecord(value)) {
      shape[key] = true;
      continue;
    }
    const entries: Record<string, true | string[]> = {};
    for (const [name, entry] of Object.entries(value)) {
      entries[name] = isRecord(entry) ? Object.keys(entry) : true;
    }
    shape[key] = entries;
  }
  return shape;
}

/**
 * The canonical JSON of the values `shape` names in a JSON or TOML config's
 * text, or undefined when the text does not parse. A key missing from the
 * file is left out, so removing a managed key changes the result.
 */
export function managedKeysProjection(
  path: string,
  content: string,
  shape: ManagedKeyShape,
): string | undefined {
  let parsed: Record<string, unknown> | undefined;
  if (/\.toml$/i.test(path)) {
    try {
      const value: unknown = parseToml(content);
      parsed = isRecord(value) ? value : undefined;
    } catch {
      parsed = undefined;
    }
  } else {
    parsed = parseJsonObject(content) ?? undefined;
  }
  if (!parsed) return undefined;
  const projection: Record<string, unknown> = {};
  for (const [key, keyShape] of Object.entries(shape)) {
    if (!Object.hasOwn(parsed, key)) continue;
    const value = parsed[key];
    if (keyShape === true || !isRecord(value)) {
      projection[key] = keyShape === true ? value : { "#not-an-object": value };
      continue;
    }
    const entries: Record<string, unknown> = {};
    for (const [name, entryShape] of Object.entries(keyShape)) {
      if (!Object.hasOwn(value, name)) continue;
      const entry = value[name];
      if (entryShape === true || !isRecord(entry)) {
        entries[name] = entryShape === true ? entry : { "#not-an-object": entry };
        continue;
      }
      const kept: Record<string, unknown> = {};
      for (const entryKey of entryShape) {
        if (Object.hasOwn(entry, entryKey)) kept[entryKey] = entry[entryKey];
      }
      entries[name] = kept;
    }
    projection[key] = entries;
  }
  return canonicalJson({ shape, values: projection });
}

export function jsonValuesEqual(left: unknown, right: unknown): boolean {
  return canonicalJson(left) === canonicalJson(right);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && Array.isArray(value) === false;
}

export function parseJsonObject(raw: string): Record<string, unknown> | null {
  const errors: ParseError[] = [];
  const parsed: unknown = parseJsonc(raw, errors, { allowTrailingComma: true });
  if (errors.length > 0 || !isRecord(parsed)) {
    return null;
  }
  return parsed;
}

function detectJsonFormatting(text: string): FormattingOptions {
  const insertFinalNewline = text.endsWith("\n") || text.endsWith("\r\n");
  const eol = text.includes("\r\n") ? "\r\n" : "\n";
  if (/\n\t\S/.test(text) || /\n\t"/.test(text)) {
    return { tabSize: 1, insertSpaces: false, insertFinalNewline, eol };
  }
  const match = text.match(/\n( +)"/);
  return {
    tabSize: match?.[1]?.length ?? 2,
    insertSpaces: true,
    insertFinalNewline,
    eol,
  };
}

function stringifyNewJson(value: Record<string, unknown>, tabSize = 2): string {
  return `${JSON.stringify(value, null, tabSize)}\n`;
}

/**
 * One managed entry merged onto the live one: HarnessTap's keys in its own
 * order, then the live keys it does not write, so they stay.
 */
function mergeEntry(
  live: Record<string, unknown>,
  managed: Record<string, unknown>,
): Record<string, unknown> {
  const merged: Record<string, unknown> = { ...managed };
  for (const [key, value] of Object.entries(live)) {
    if (!(key in merged)) merged[key] = value;
  }
  return merged;
}

function overlayRecords(
  existing: Record<string, unknown>,
  overlay: Record<string, unknown>,
  mergeObjectKeys: ReadonlySet<string>,
): Record<string, unknown> {
  const merged: Record<string, unknown> = { ...existing };
  for (const [key, value] of Object.entries(overlay)) {
    if (mergeObjectKeys.has(key) && isRecord(existing[key]) && isRecord(value)) {
      const entries: Record<string, unknown> = { ...existing[key] };
      for (const [name, entry] of Object.entries(value)) {
        const live = entries[name];
        entries[name] = isRecord(live) && isRecord(entry) ? mergeEntry(live, entry) : entry;
      }
      merged[key] = entries;
      continue;
    }
    merged[key] = value;
  }
  return merged;
}

function collectChangedPaths(
  existing: Record<string, unknown>,
  merged: Record<string, unknown>,
  prefix: JSONPath,
  mergeObjectKeys: ReadonlySet<string>,
  removeMissing: boolean,
): Array<{ path: JSONPath; value: unknown }> {
  const diffs: Array<{ path: JSONPath; value: unknown }> = [];
  for (const key of Object.keys(merged)) {
    const path: JSONPath = [...prefix, key];
    const next = merged[key];
    const prev = existing[key];
    if (jsonValuesEqual(prev, next)) {
      continue;
    }
    if (
      prefix.length === 0
      && mergeObjectKeys.has(key)
      && isRecord(prev)
      && isRecord(next)
    ) {
      diffs.push(...collectChangedPaths(prev, next, path, new Set(), removeMissing));
      continue;
    }
    diffs.push({ path, value: next });
  }
  if (removeMissing) {
    for (const key of Object.keys(existing)) {
      if (key in merged) {
        continue;
      }
      diffs.push({ path: [...prefix, key], value: undefined });
    }
  }
  return diffs;
}

/** `raw` without the JSON property at `path`, keeping comments and layout. */
export function removeJsonPath(raw: string, path: JSONPath): string {
  return applyEdits(raw, modify(raw, path, undefined, { formattingOptions: detectJsonFormatting(raw) }));
}

export function applyJsonObjectPreservingFormat(
  existingRaw: string,
  existing: Record<string, unknown>,
  merged: Record<string, unknown>,
  mergeObjectKeys: ReadonlySet<string> = new Set(),
  removeMissing = false,
): string {
  if (jsonValuesEqual(existing, merged)) {
    return existingRaw;
  }
  const formatting = detectJsonFormatting(existingRaw);
  let text = existingRaw;
  for (const diff of collectChangedPaths(
    existing,
    merged,
    [],
    mergeObjectKeys,
    removeMissing,
  )) {
    text = applyEdits(
      text,
      modify(text, diff.path, diff.value, { formattingOptions: formatting }),
    );
  }
  if (formatting.insertFinalNewline) {
    return ensureTrailingNewline(text);
  }
  return text;
}

/**
 * A live config file HarnessTap cannot parse. HarnessTap never rewrites such a
 * file: the caller leaves it as it is and warns.
 */
export class UnparseableConfigError extends Error {
  constructor(format: "JSON" | "TOML" | "YAML") {
    super(`The file is not valid ${format}, so HarnessTap left it unchanged`);
    this.name = "UnparseableConfigError";
  }
}

/**
 * A live config that parses but whose layout HarnessTap cannot update in place
 * without changing other entries. Like an unparseable file, it is left as it is.
 */
export class UneditableConfigError extends UnparseableConfigError {
  constructor(format: "TOML") {
    super(format);
    this.message = `HarnessTap cannot update this ${format} file in place, so it left it unchanged`;
    this.name = "UneditableConfigError";
  }
}

/** The warning for a shared config file HarnessTap left alone because it cannot update it in place. */
export function uneditableConfigWarning(harness: string, path: string): SurfaceWarning {
  return {
    harness,
    path,
    category: "uneditable-config",
    message: `${path} is laid out in a way HarnessTap cannot update without changing other entries, so HarnessTap left it unchanged and did not update it.`,
    alias_harnesses: [],
  };
}

/** The warning for a shared config file HarnessTap left alone because it cannot parse it. */
export function unreadableConfigWarning(harness: string, path: string): SurfaceWarning {
  return {
    harness,
    path,
    category: "unreadable-config",
    message: `${path} could not be read, so HarnessTap left it unchanged and did not update it. Fix the file, then apply again.`,
    alias_harnesses: [],
  };
}

/**
 * The live JSON object with `overlay` merged in, keeping the live file's
 * formatting and comments. Under `mergeObjectKeys`, entries are merged one by
 * one, and an entry that is an object on both sides is merged key by key, so
 * keys HarnessTap does not write stay. A blank or missing file gets a new one;
 * a file that does not parse as a JSON object throws `UnparseableConfigError`.
 */
export function overlayJsonPreservingFormat(
  existingRaw: string | null | undefined,
  overlay: Record<string, unknown>,
  options?: {
    mergeObjectKeys?: string[];
  },
): string {
  const mergeObjectKeys = new Set(options?.mergeObjectKeys ?? []);
  if (!existingRaw || existingRaw.trim().length === 0) {
    return stringifyNewJson(overlay);
  }
  const existing = parseJsonObject(existingRaw);
  if (!existing) {
    throw new UnparseableConfigError("JSON");
  }
  const merged = overlayRecords(existing, overlay, mergeObjectKeys);
  return applyJsonObjectPreservingFormat(existingRaw, existing, merged, mergeObjectKeys);
}

export function applyJsonObjectUpdatePreservingFormat(
  existingRaw: string,
  next: Record<string, unknown>,
): string {
  const existing = parseJsonObject(existingRaw);
  if (!existing) {
    return stringifyNewJson(next);
  }
  return applyJsonObjectPreservingFormat(existingRaw, existing, next, new Set(), true);
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

function quoteTomlKey(key: string): string {
  if (/^[A-Za-z0-9_-]+$/.test(key)) {
    return key;
  }
  return JSON.stringify(key);
}

function formatTomlScalar(value: unknown): string {
  if (typeof value === "string") {
    return JSON.stringify(value);
  }
  if (typeof value === "boolean" || typeof value === "number") {
    return String(value);
  }
  if (value === null || value === undefined) {
    return '""';
  }
  if (Array.isArray(value)) {
    return `[${value.map((entry) => formatTomlScalar(entry)).join(", ")}]`;
  }
  if (isRecord(value)) {
    return formatInlineTomlTable(value);
  }
  return JSON.stringify(String(value));
}

function formatInlineTomlTable(value: Record<string, unknown>): string {
  const parts = Object.entries(value).map(
    ([key, entry]) => `${quoteTomlKey(key)} = ${formatTomlScalar(entry)}`,
  );
  return `{ ${parts.join(", ")} }`;
}

function recordFromPath(path: string[], value: unknown): Record<string, unknown> {
  const root: Record<string, unknown> = {};
  let cursor = root;
  for (let index = 0; index < path.length - 1; index++) {
    const key = path[index];
    if (!key) {
      continue;
    }
    const child: Record<string, unknown> = {};
    cursor[key] = child;
    cursor = child;
  }
  const last = path[path.length - 1];
  if (last) {
    cursor[last] = value;
  }
  return root;
}

function appendTomlFragment(text: string, path: string[], value: unknown): string {
  const fragment = stringifyToml(recordFromPath(path, value)).trimEnd();
  const base = text.endsWith("\n") || text.length === 0 ? text : `${text}\n`;
  return `${base}${fragment}\n`;
}

function insertRootAssignment(text: string, key: string, value: unknown): string {
  const formatted = `${quoteTomlKey(key)} = ${formatTomlScalar(value)}\n`;
  const tableIndex = text.search(/^[ \t]*\[/m);
  if (tableIndex < 0) {
    return `${ensureTrailingNewline(text)}${formatted}`;
  }
  const prefix = text.slice(0, tableIndex);
  const suffix = text.slice(tableIndex);
  const base = prefix.endsWith("\n") || prefix.length === 0 ? prefix : `${prefix}\n`;
  return `${base}${formatted}${suffix}`;
}

/** The key as a live file may spell it: bare, or in double or single quotes. */
function tomlKeyPattern(key: string): string {
  const escaped = escapeRegExp(key);
  return `(?:${escaped}|"${escaped}"|'${escaped}')`;
}

function replaceTomlAssignment(text: string, key: string, value: unknown): string {
  const formatted = `${quoteTomlKey(key)} = ${formatTomlScalar(value)}`;
  const pattern = new RegExp(
    `(^|\\n)([ \\t]*)${tomlKeyPattern(key)}\\s*=\\s*(?:\\{[^\\n]*\\}|[^\\n]+)`,
  );
  if (pattern.test(text)) {
    return text.replace(pattern, `$1$2${formatted}`);
  }
  return text;
}

function tableHeader(path: string[]): string {
  return `[${path.map((part) => quoteTomlKey(part)).join(".")}]`;
}

function replaceInTable(
  text: string,
  tablePath: string[],
  key: string,
  value: unknown,
): string {
  if (tablePath.length === 0) {
    const next = replaceTomlAssignment(text, key, value);
    if (next !== text) {
      return next;
    }
    if (isRecord(value)) {
      return appendTomlFragment(text, [key], value);
    }
    return insertRootAssignment(text, key, value);
  }
  const header = tableHeader(tablePath);
  const start = text.indexOf(header);
  if (start < 0) {
    return appendTomlFragment(text, [...tablePath, key], value);
  }
  const after = start + header.length;
  const nextHeader = text.slice(after).search(/\n[ \t]*\[/);
  const end = nextHeader < 0 ? text.length : after + nextHeader;
  const section = text.slice(start, end);
  let updated = replaceTomlAssignment(section, key, value);
  if (updated === section) {
    // Not in the table yet: add it after the table's last line.
    const body = section.replace(/\n*$/, "");
    updated = `${body}\n${quoteTomlKey(key)} = ${formatTomlScalar(value)}${section.slice(body.length)}`;
  }
  return `${text.slice(0, start)}${updated}${text.slice(end)}`;
}

function removeTomlAssignment(text: string, key: string): string {
  const pattern = new RegExp(
    `(^|\\n)[ \\t]*${escapeRegExp(key)}\\s*=\\s*(?:\\{[^\\n]*\\}|[^\\n]+)\\n?`,
  );
  return text.replace(pattern, "$1");
}

function removeTomlTable(text: string, path: string[]): string {
  const dotted = path.map((part) => quoteTomlKey(part)).join(".");
  const headerPattern = new RegExp(`\\[${escapeRegExp(dotted)}(?:\\.[^\\]]+)?\\]`);
  let next = text;
  let removed = false;
  while (true) {
    const match = headerPattern.exec(next);
    if (!match || match.index === undefined) {
      break;
    }
    const start = match.index;
    const lineStart = start > 0 ? next.lastIndexOf("\n", start - 1) + 1 : 0;
    const after = start + match[0].length;
    const nextHeader = next.slice(after).search(/\n[ \t]*\[/);
    const end = nextHeader < 0 ? next.length : after + nextHeader;
    next = `${next.slice(0, lineStart)}${next.slice(end).replace(/^\n/, "")}`;
    removed = true;
    headerPattern.lastIndex = 0;
  }
  if (removed) {
    return next.replace(/\n{3,}/g, "\n\n");
  }
  return removeTomlAssignment(text, path[path.length - 1] ?? "");
}

/**
 * `text` with the inline table assigned to `key` in the table at `tablePath`
 * replaced by `value`, or undefined when that table has no such assignment.
 */
function rewriteInlineTable(
  text: string,
  tablePath: string[],
  key: string,
  value: Record<string, unknown>,
): string | undefined {
  let start = 0;
  let end = text.search(/^[ \t]*\[/m);
  if (end < 0) end = text.length;
  if (tablePath.length > 0) {
    const header = tableHeader(tablePath);
    start = text.indexOf(header);
    if (start < 0) return undefined;
    const after = start + header.length;
    const nextHeader = text.slice(after).search(/\n[ \t]*\[/);
    end = nextHeader < 0 ? text.length : after + nextHeader;
  }
  const section = text.slice(start, end);
  const inline = new RegExp(`(^|\\n)[ \\t]*${tomlKeyPattern(key)}\\s*=\\s*\\{`);
  if (!inline.test(section)) return undefined;
  return `${text.slice(0, start)}${replaceTomlAssignment(section, key, value)}${text.slice(end)}`;
}

/**
 * `merged` plus the live keys it leaves out, at every depth where both sides
 * are tables: what an upsert that never removes keys leaves in the file.
 */
function withLiveKeys(
  existing: Record<string, unknown>,
  merged: Record<string, unknown>,
): Record<string, unknown> {
  const result: Record<string, unknown> = { ...existing, ...merged };
  for (const [key, value] of Object.entries(merged)) {
    const live = existing[key];
    if (isRecord(value) && isRecord(live)) result[key] = withLiveKeys(live, value);
  }
  return result;
}

function upsertTomlObject(
  text: string,
  tablePath: string[],
  existing: Record<string, unknown> | undefined,
  merged: Record<string, unknown>,
  removeMissing: boolean,
): string {
  let next = text;
  for (const [key, value] of Object.entries(merged)) {
    const previous = existing?.[key];
    if (jsonValuesEqual(previous, value)) {
      continue;
    }
    if (isRecord(value) && isRecord(previous)) {
      // Written inline (`key = { ... }`): rewrite that assignment, since a
      // `[table]` for the same key would define it twice.
      const inline = rewriteInlineTable(
        next,
        tablePath,
        key,
        removeMissing ? value : withLiveKeys(previous, value),
      );
      if (inline !== undefined) {
        next = inline;
        continue;
      }
      next = upsertTomlObject(next, [...tablePath, key], previous, value, removeMissing);
      continue;
    }
    if (isRecord(value) && previous === undefined) {
      next = appendTomlFragment(next, [...tablePath, key], value);
      continue;
    }
    next = replaceInTable(next, tablePath, key, value);
  }
  if (removeMissing && existing) {
    for (const key of Object.keys(existing)) {
      if (key in merged) {
        continue;
      }
      if (isRecord(existing[key])) {
        next = removeTomlTable(next, [...tablePath, key]);
        continue;
      }
      if (tablePath.length === 0) {
        next = removeTomlAssignment(next, key);
        continue;
      }
      const header = tableHeader(tablePath);
      const start = next.indexOf(header);
      if (start < 0) {
        continue;
      }
      const after = start + header.length;
      const nextHeader = next.slice(after).search(/\n[ \t]*\[/);
      const end = nextHeader < 0 ? next.length : after + nextHeader;
      const section = removeTomlAssignment(next.slice(start, end), key);
      next = `${next.slice(0, start)}${section}${next.slice(end)}`;
    }
  }
  return next;
}

export function overlayTomlPreservingFormat(
  existingRaw: string | null | undefined,
  overlay: Record<string, unknown>,
  mergeDocuments: (
    existing: Record<string, unknown>,
    overlay: Record<string, unknown>,
  ) => Record<string, unknown>,
): string {
  if (!existingRaw || existingRaw.trim().length === 0) {
    return ensureTrailingNewline(stringifyToml(overlay));
  }
  let existing: Record<string, unknown>;
  try {
    const parsed: unknown = parseToml(existingRaw);
    existing = isRecord(parsed) ? parsed : {};
  } catch {
    // Never replace a live file HarnessTap cannot read.
    throw new UnparseableConfigError("TOML");
  }
  const merged = mergeDocuments(existing, overlay);
  if (jsonValuesEqual(existing, merged)) {
    return existingRaw;
  }
  const next = ensureTrailingNewline(upsertTomlObject(existingRaw, [], existing, merged, false));
  // The edit works line by line; check it says what was meant, or leave the file alone.
  let written: unknown;
  try {
    written = parseToml(next);
  } catch {
    throw new UneditableConfigError("TOML");
  }
  if (!jsonValuesEqual(written, withLiveKeys(existing, merged))) {
    throw new UneditableConfigError("TOML");
  }
  return next;
}

export function applyTomlObjectUpdatePreservingFormat(
  existingRaw: string,
  next: Record<string, unknown>,
): string {
  let existing: Record<string, unknown>;
  try {
    const parsed: unknown = parseToml(existingRaw);
    existing = isRecord(parsed) ? parsed : {};
  } catch {
    return ensureTrailingNewline(stringifyToml(next));
  }
  if (jsonValuesEqual(existing, next)) {
    return existingRaw;
  }
  return ensureTrailingNewline(upsertTomlObject(existingRaw, [], existing, next, true));
}
