import { parse } from "yaml";

/**
 * Rewrite a YAML document as `next` while keeping the text of every part whose
 * value does not change, comments and layout included.
 *
 * Works line by line on block mappings and block sequences, by key and by
 * position: an unchanged entry keeps its lines, a changed mapping in block
 * style is edited entry by entry, anything else that changes is re-emitted
 * with `emit` at its indentation, and new entries go after the last one. The
 * result must parse back to `next` (compared as JSON text); when it does not,
 * or the source has a shape this does not handle, `fallback()` is returned.
 */
export function editYamlPreservingComments(
  source: string,
  next: unknown,
  emit: (value: unknown) => string,
  fallback: () => string,
): string {
  let old: unknown;
  try {
    old = parse(source);
  } catch {
    return fallback();
  }
  if (sameValue(old, next)) return source;
  const lines = source.split("\n");
  let edited: string[] | undefined;
  if (isRecord(old) && isRecord(next)) {
    edited = editMapping(lines, 0, old, next, emit, true);
  } else if (Array.isArray(old) && Array.isArray(next)) {
    edited = editSequence(lines, 0, old, next, emit, true);
  }
  if (!edited) return fallback();
  const text = edited.join("\n");
  try {
    if (sameValue(parse(text), next)) return text;
  } catch {
    // fall through
  }
  return fallback();
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function sameValue(a: unknown, b: unknown): boolean {
  return JSON.stringify(a) === JSON.stringify(b);
}

function indentOf(line: string): number {
  let n = 0;
  while (n < line.length && line[n] === " ") n++;
  return n;
}

function isBlankOrComment(line: string): boolean {
  const trimmed = line.replace(/\r$/, "").trim();
  return trimmed === "" || trimmed.startsWith("#");
}

function isDocumentMarker(line: string): boolean {
  return /^(---|\.\.\.)(\s|$)/.test(line) || line.startsWith("%");
}

/** `value` emitted with `emit`, each non-empty line indented by `indent` spaces. */
function emitAt(value: unknown, indent: number, emit: (value: unknown) => string): string[] {
  const text = emit(value).replace(/\n+$/, "");
  const pad = " ".repeat(indent);
  return text.split("\n").map((line) => (line === "" ? line : pad + line));
}

/** The last line of `[start, end)` that is not blank or a comment, plus one. */
function contentEnd(lines: string[], start: number, end: number): number {
  let last = end;
  while (last > start && isBlankOrComment(lines[last - 1] ?? "")) last--;
  return last;
}

/** The key a block mapping line names, or undefined when the line alone does not parse as one entry. */
function lineKey(line: string): { key: string; blockValue: boolean } | undefined {
  let parsed: unknown;
  try {
    parsed = parse(line.trimStart());
  } catch {
    return undefined;
  }
  if (!isRecord(parsed)) return undefined;
  const keys = Object.keys(parsed);
  const [key] = keys;
  if (keys.length !== 1 || key === undefined) return undefined;
  return { key, blockValue: parsed[key] === null };
}

function editMapping(
  lines: string[],
  indent: number,
  old: Record<string, unknown>,
  next: Record<string, unknown>,
  emit: (value: unknown) => string,
  root: boolean,
): string[] | undefined {
  const starts: number[] = [];
  const keys: string[] = [];
  const blockValues: boolean[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? "";
    if (isBlankOrComment(line) || indentOf(line) > indent) continue;
    if (root && isDocumentMarker(line) && starts.length === 0) continue;
    if (indentOf(line) < indent || line[indent] === "?") return undefined;
    // An indentless sequence belongs to the entry above it.
    if (line[indent] === "-" && /^-(\s|$)/.test(line.slice(indent))) {
      if (starts.length === 0) return undefined;
      continue;
    }
    const found = lineKey(line);
    if (!found) return undefined;
    starts.push(i);
    keys.push(found.key);
    blockValues.push(found.blockValue);
  }
  const oldKeys = Object.keys(old);
  if (keys.length !== oldKeys.length || new Set(keys).size !== keys.length) return undefined;
  if (keys.some((key) => !Object.hasOwn(old, key))) return undefined;
  // `next` keeps the live keys in their order, then adds new ones.
  const nextKeys = Object.keys(next);
  const kept = nextKeys.filter((key) => Object.hasOwn(old, key));
  const keptInOrder = keys.filter((key) => Object.hasOwn(next, key));
  if (kept.join("\u0000") !== keptInOrder.join("\u0000")) return undefined;
  if (nextKeys.slice(kept.length).some((key) => Object.hasOwn(old, key))) return undefined;

  const out: string[] = lines.slice(0, starts[0] ?? lines.length);
  let lastContent = out.length;
  for (let k = 0; k < starts.length; k++) {
    const start = starts[k] ?? 0;
    const end = starts[k + 1] ?? lines.length;
    const stop = contentEnd(lines, start, end);
    const key = keys[k] ?? "";
    const trailing = lines.slice(stop, end);
    if (!Object.hasOwn(next, key)) {
      out.push(...trailing);
      continue;
    }
    if (sameValue(old[key], next[key])) {
      out.push(...lines.slice(start, stop));
    } else {
      let body: string[] | undefined;
      const childLines = lines.slice(start + 1, stop);
      const firstChild = childLines.find((line) => !isBlankOrComment(line));
      if (blockValues[k] && firstChild !== undefined && indentOf(firstChild) >= indent) {
        const childIndent = indentOf(firstChild);
        const oldValue = old[key];
        const nextValue = next[key];
        if (isRecord(oldValue) && isRecord(nextValue) && childIndent > indent) {
          body = editMapping(childLines, childIndent, oldValue, nextValue, emit, false);
        } else if (Array.isArray(oldValue) && Array.isArray(nextValue) && firstChild.trimStart().startsWith("-")) {
          body = editSequence(childLines, childIndent, oldValue, nextValue, emit, false);
        }
      }
      out.push(...(body ? [lines[start] ?? "", ...body] : emitAt({ [key]: next[key] }, indent, emit)));
    }
    lastContent = out.length;
    out.push(...trailing);
  }
  const added = nextKeys.slice(kept.length);
  if (added.length > 0) {
    const tail = out.splice(lastContent);
    for (const key of added) out.push(...emitAt({ [key]: next[key] }, indent, emit));
    out.push(...tail);
  }
  return out;
}

function editSequence(
  lines: string[],
  indent: number,
  old: unknown[],
  next: unknown[],
  emit: (value: unknown) => string,
  root: boolean,
): string[] | undefined {
  const starts: number[] = [];
  for (let i = 0; i < lines.length; i++) {
    const line = lines[i] ?? "";
    if (isBlankOrComment(line) || indentOf(line) > indent) continue;
    if (root && isDocumentMarker(line) && starts.length === 0) continue;
    if (indentOf(line) < indent || line[indent] !== "-" || !/^-(\s|$)/.test(line.slice(indent))) {
      return undefined;
    }
    starts.push(i);
  }
  if (starts.length !== old.length) return undefined;

  const out: string[] = lines.slice(0, starts[0] ?? lines.length);
  let lastContent = out.length;
  for (let k = 0; k < starts.length; k++) {
    const start = starts[k] ?? 0;
    const end = starts[k + 1] ?? lines.length;
    const stop = contentEnd(lines, start, end);
    const trailing = lines.slice(stop, end);
    if (k >= next.length) {
      out.push(...trailing);
      continue;
    }
    if (sameValue(old[k], next[k])) {
      out.push(...lines.slice(start, stop));
    } else {
      let body: string[] | undefined;
      const oldItem = old[k];
      const nextItem = next[k];
      const first = lines[start] ?? "";
      const keyColumn = indentOf(first.slice(indent + 1)) + indent + 1;
      if (isRecord(oldItem) && isRecord(nextItem) && keyColumn < first.length) {
        // The item's first entry shares the `-` line: edit it as a mapping at
        // the column after the dash, then put the dash back.
        const item = [`${" ".repeat(keyColumn)}${first.slice(keyColumn)}`, ...lines.slice(start + 1, stop)];
        const edited = editMapping(item, keyColumn, oldItem, nextItem, emit, false);
        const head = edited?.[0];
        if (edited && head !== undefined && indentOf(head) === keyColumn) {
          edited[0] = `${first.slice(0, keyColumn)}${head.slice(keyColumn)}`;
          body = edited;
        }
      }
      out.push(...(body ?? emitAt([nextItem], indent, emit)));
    }
    lastContent = out.length;
    out.push(...trailing);
  }
  if (next.length > old.length) {
    const tail = out.splice(lastContent);
    out.push(...emitAt(next.slice(old.length), indent, emit));
    out.push(...tail);
  }
  return out;
}
