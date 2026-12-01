import { createHash } from "node:crypto";
import { parse as parseToml } from "smol-toml";
import type { ManagedEntryRecord } from "../types.js";
import { parseJsonObject, removeJsonPath } from "./format-preserving-config.js";

function canonical(value: unknown): unknown {
  if (Array.isArray(value)) {
    return value.map(canonical);
  }
  if (value && typeof value === "object") {
    return Object.fromEntries(
      Object.keys(value as Record<string, unknown>)
        .sort()
        .map((key) => [key, canonical((value as Record<string, unknown>)[key])]),
    );
  }
  return value;
}

/** Identity of one list entry in the record: a hash, so the record never holds config values. */
export function entryHash(value: unknown): string {
  return createHash("sha256")
    .update(JSON.stringify(canonical(value)) ?? "undefined")
    .digest("hex")
    .slice(0, 16);
}

export interface ListMerge {
  list: unknown[];
  recorded: string[];
}

/**
 * Merge the entries HarnessTap manages into a live list.
 * Live entries stay in place. A live entry is removed only when the record says
 * HarnessTap added it and HarnessTap no longer manages it (one occurrence per
 * recorded hash). Managed entries missing from the list are appended. The new
 * record holds the managed entries HarnessTap added now or added before; a managed
 * entry the user already had is not recorded, so it is never removed later.
 */
export function mergeManagedList(
  live: unknown,
  managed: readonly unknown[],
  previous: readonly string[] | undefined,
): ListMerge {
  const liveList = Array.isArray(live) ? live : [];
  const managedHashes = new Set(managed.map(entryHash));
  const ours = new Set(previous ?? []);
  const removed = new Set<string>();
  const liveHashes = new Set<string>();
  const list: unknown[] = [];
  for (const entry of liveList) {
    const hash = entryHash(entry);
    if (ours.has(hash) && !managedHashes.has(hash) && !removed.has(hash)) {
      removed.add(hash);
      continue;
    }
    liveHashes.add(hash);
    list.push(entry);
  }
  const recorded: string[] = [];
  for (const entry of managed) {
    const hash = entryHash(entry);
    if (!liveHashes.has(hash)) {
      list.push(entry);
      liveHashes.add(hash);
      recorded.push(hash);
    } else if (ours.has(hash) && !recorded.includes(hash)) {
      recorded.push(hash);
    }
  }
  return { list, recorded };
}

/**
 * Merge named lists in one section (permission actions, hook events) entry by entry.
 * Returns the lists to overlay and the new record for `prefix.<name>`. A list that
 * HarnessTap no longer writes but whose record still names entries is cleaned too;
 * when nothing is left in it, its value is `whenEmpty`.
 */
export function mergeManagedLists(
  liveSection: unknown,
  managedSection: Readonly<Record<string, readonly unknown[]>>,
  record: ManagedEntryRecord | undefined,
  prefix: string,
  whenEmpty: unknown[] | undefined,
): { section: Record<string, unknown[] | undefined>; recorded: ManagedEntryRecord } {
  const live =
    liveSection && typeof liveSection === "object" && !Array.isArray(liveSection)
      ? (liveSection as Record<string, unknown>)
      : {};
  const section: Record<string, unknown[] | undefined> = {};
  const recorded: ManagedEntryRecord = {};
  for (const [name, entries] of Object.entries(managedSection)) {
    const merged = mergeManagedList(live[name], entries, record?.[`${prefix}.${name}`]);
    section[name] = merged.list;
    if (merged.recorded.length > 0) {
      recorded[`${prefix}.${name}`] = merged.recorded;
    }
  }
  for (const [key, previous] of Object.entries(record ?? {})) {
    if (!key.startsWith(`${prefix}.`)) continue;
    const name = key.slice(prefix.length + 1);
    if (Object.hasOwn(managedSection, name) || !Array.isArray(live[name])) continue;
    const merged = mergeManagedList(live[name], [], previous);
    if (merged.list.length !== (live[name] as unknown[]).length) {
      section[name] = merged.list.length > 0 ? merged.list : whenEmpty;
    }
  }
  return { section, recorded };
}

/** `key` of the live JSON object in `raw`, or undefined when there is none or it does not parse. */
export function liveJsonSection(raw: string | null | undefined, key: string): unknown {
  if (raw == null) return undefined;
  return parseJsonObject(raw)?.[key];
}

/** `key` of the live TOML document in `raw`, or undefined when there is none or it does not parse. */
export function liveTomlSection(raw: string | null | undefined, key: string): unknown {
  if (raw == null) return undefined;
  try {
    return (parseToml(raw) as Record<string, unknown>)[key];
  } catch {
    return undefined;
  }
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return value !== null && typeof value === "object" && !Array.isArray(value);
}

function serverFieldKey(serversKey: string, name: string, field: string): string {
  return `${serversKey}.${name}.${field}`;
}

/** `raw` without `field` in the TOML table of server `name`, or undefined when that cannot be done cleanly. */
function removeTomlServerField(
  raw: string,
  serversKey: string,
  name: string,
  field: string,
  live: Record<string, unknown>,
): string | undefined {
  const quoted = (part: string) => (/^[A-Za-z0-9_-]+$/.test(part) ? part : JSON.stringify(part));
  const header = new RegExp(
    `^[ \\t]*\\[[ \\t]*${escapeRegExp(serversKey)}[ \\t]*\\.[ \\t]*(?:${escapeRegExp(quoted(name))}|"${escapeRegExp(name)}"|'${escapeRegExp(name)}')[ \\t]*\\][ \\t]*$`,
    "m",
  );
  const match = header.exec(raw);
  if (!match) return undefined;
  const after = match.index + match[0].length;
  const nextHeader = raw.slice(after).search(/\n[ \t]*\[/);
  const end = nextHeader < 0 ? raw.length : after + nextHeader;
  const section = raw.slice(after, end);
  const key = `(?:${escapeRegExp(field)}|"${escapeRegExp(field)}"|'${escapeRegExp(field)}')`;
  const assignment = new RegExp(`\\n[ \\t]*${key}[ \\t]*=[^\\n]*`);
  if (!assignment.test(section)) return undefined;
  const next = `${raw.slice(0, after)}${section.replace(assignment, "")}${raw.slice(end)}`;
  // Only a one-line assignment can be removed this way: check the result.
  const expected = structuredClone(live);
  const servers = expected[serversKey] as Record<string, Record<string, unknown>>;
  delete servers[name]?.[field];
  try {
    return JSON.stringify(canonical(parseToml(next))) === JSON.stringify(canonical(expected))
      ? next
      : undefined;
  } catch {
    return undefined;
  }
}

function escapeRegExp(value: string): string {
  return value.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
}

/**
 * For servers that HarnessTap now writes without a command (they moved to a remote
 * transport): `existing` without the live `fields` (command, args) whose value is
 * still what the record says HarnessTap last wrote there. A value the user changed,
 * or one with no record, is kept. Also returns the record of the fields HarnessTap
 * writes now. A TOML field that cannot be removed cleanly is kept.
 */
export function dropStaleServerFields(
  existing: string | null | undefined,
  format: "json" | "toml",
  serversKey: string,
  servers: Readonly<Record<string, object>>,
  record: ManagedEntryRecord | undefined,
  fields: readonly string[],
  commandField = "command",
): { existing: string | null | undefined; recorded: ManagedEntryRecord } {
  const recorded: ManagedEntryRecord = {};
  const entries = Object.entries(servers) as Array<[string, Record<string, unknown>]>;
  for (const [name, entry] of entries) {
    for (const field of fields) {
      if (entry[field] !== undefined) {
        recorded[serverFieldKey(serversKey, name, field)] = [entryHash(entry[field])];
      }
    }
  }
  if (existing == null || !record) return { existing, recorded };
  let live: Record<string, unknown> | null;
  if (format === "json") {
    live = parseJsonObject(existing);
  } else {
    try {
      const parsed: unknown = parseToml(existing);
      live = isRecord(parsed) ? parsed : null;
    } catch {
      live = null;
    }
  }
  const liveServers = live?.[serversKey];
  if (!live || !isRecord(liveServers)) return { existing, recorded };
  let next = existing;
  for (const [name, entry] of entries) {
    if (entry[commandField] !== undefined) continue;
    const liveEntry = liveServers[name];
    if (!isRecord(liveEntry)) continue;
    for (const field of fields) {
      if (entry[field] !== undefined || liveEntry[field] === undefined) continue;
      const previous = record[serverFieldKey(serversKey, name, field)];
      if (!previous?.includes(entryHash(liveEntry[field]))) continue;
      if (format === "json") {
        next = removeJsonPath(next, [serversKey, name, field]);
      } else {
        const removed = removeTomlServerField(next, serversKey, name, field, live);
        if (removed === undefined) continue;
        next = removed;
        delete liveEntry[field];
      }
    }
  }
  return { existing: next, recorded };
}
