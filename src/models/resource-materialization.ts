import { getDb } from "../db/connection.js";
import { computationSlot, inStatusComputation } from "../services/status-computation.js";
import { ulid } from "ulid";
import type {
  ManagedEntryRecord,
  MaterializationAction,
  MaterializationScope,
  ResourceMaterialization,
} from "../types.js";

interface ResourceMaterializationRow {
  id: string;
  resource_id: string;
  scope: MaterializationScope;
  project_id: string | null;
  root_path: string;
  platform_id: string;
  path: string;
  action: MaterializationAction;
  ownership_key: string;
  generated_hash: string;
  managed_container: number;
  created_at: string;
  updated_at: string;
  managed_entries?: string | null;
}

function rowToMaterialization(
  row: ResourceMaterializationRow,
): ResourceMaterialization {
  const { managed_entries: _managedEntries, ...rest } = row;
  return {
    ...rest,
    managed_container: row.managed_container === 1,
  };
}

function parseRecord(raw: string | null | undefined): ManagedEntryRecord | undefined {
  if (!raw) return undefined;
  try {
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) return undefined;
    const record: ManagedEntryRecord = {};
    for (const [key, hashes] of Object.entries(parsed)) {
      if (Array.isArray(hashes)) record[key] = hashes.filter((hash): hash is string => typeof hash === "string");
    }
    return record;
  } catch {
    return undefined;
  }
}

/**
 * Per path under `rootPath`, the entries HarnessTap recorded for `platformId`
 * the last time it wrote there: the union over the path's ownership rows. A
 * path whose rows hold no record is left out, so its live entries are all kept.
 */
export function managedEntryRecordsAt(
  rootPath: string,
  platformId: string,
): Record<string, ManagedEntryRecord> {
  const rows = queryMaterializations(
    `SELECT path, managed_entries FROM resource_materializations
     WHERE root_path = ? AND platform_id = ? AND managed_entries IS NOT NULL
     ORDER BY path, id`,
    [rootPath, platformId],
  ) as unknown as Array<{ path: string; managed_entries: string | null }>;
  const sets = new Map<string, Map<string, Set<string>>>();
  for (const row of rows) {
    const record = parseRecord(row.managed_entries);
    if (!record) continue;
    const byKey = sets.get(row.path) ?? new Map<string, Set<string>>();
    sets.set(row.path, byKey);
    for (const [key, hashes] of Object.entries(record)) {
      const set = byKey.get(key) ?? new Set<string>();
      for (const hash of hashes) set.add(hash);
      byKey.set(key, set);
    }
  }
  const records: Record<string, ManagedEntryRecord> = {};
  for (const [path, byKey] of sets) {
    const record: ManagedEntryRecord = {};
    for (const [key, hashes] of byKey) record[key] = [...hashes].sort();
    records[path] = record;
  }
  return records;
}

/** Save `record` on every ownership row of `path` (what HarnessTap just wrote there). */
export function setManagedEntriesAt(
  rootPath: string,
  platformId: string,
  path: string,
  record: ManagedEntryRecord,
): void {
  const sorted: ManagedEntryRecord = {};
  for (const key of Object.keys(record).sort()) {
    const hashes = record[key];
    if (hashes && hashes.length > 0) sorted[key] = [...new Set(hashes)].sort();
  }
  getDb()
    .prepare(
      `UPDATE resource_materializations SET managed_entries = ?
       WHERE root_path = ? AND platform_id = ? AND path = ?`,
    )
    .run(JSON.stringify(sorted), rootPath, platformId, path);
}

/** Forget what HarnessTap recorded in these files (a revert restored them). */
export function clearManagedEntriesAt(rootPath: string, paths: readonly string[]): void {
  const statement = getDb().prepare(
    `UPDATE resource_materializations SET managed_entries = NULL
     WHERE root_path = ? AND path = ?`,
  );
  for (const path of new Set(paths)) statement.run(rootPath, path);
}

function queryMaterializations(
  sql: string,
  params: unknown[],
): ResourceMaterializationRow[] {
  try {
    return getDb().prepare(sql).all(...params) as ResourceMaterializationRow[];
  } catch {
    return [];
  }
}

export function recordResourceMaterialization(input: {
  resource_id: string;
  scope: MaterializationScope;
  project_id?: string | null;
  root_path: string;
  platform_id: string;
  path: string;
  action: MaterializationAction;
  ownership_key: string;
  generated_hash: string;
  managed_container?: boolean;
}): ResourceMaterialization {
  const db = getDb();
  const now = new Date().toISOString();
  const projectId = input.project_id ?? null;
  const managedContainer = input.managed_container ? 1 : 0;

  const existing = db
    .prepare(
      `SELECT id FROM resource_materializations
       WHERE resource_id = ?
         AND scope = ?
         AND project_id IS ?
         AND root_path = ?
         AND platform_id = ?
         AND path = ?
         AND ownership_key = ?`,
    )
    .get(
      input.resource_id,
      input.scope,
      projectId,
      input.root_path,
      input.platform_id,
      input.path,
      input.ownership_key,
    ) as { id: string } | undefined;

  if (existing) {
    db.prepare(
      `UPDATE resource_materializations
       SET action = ?,
           generated_hash = ?,
           managed_container = ?,
           updated_at = ?
       WHERE id = ?`,
    ).run(
      input.action,
      input.generated_hash,
      managedContainer,
      now,
      existing.id,
    );

    const row = db
      .prepare("SELECT * FROM resource_materializations WHERE id = ?")
      .get(existing.id) as ResourceMaterializationRow;
    return rowToMaterialization(row);
  }

  const id = ulid();
  db.prepare(
    `INSERT INTO resource_materializations (
      id, resource_id, scope, project_id, root_path, platform_id, path,
      action, ownership_key, generated_hash, managed_container, created_at, updated_at
    ) VALUES (?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?, ?)`,
  ).run(
    id,
    input.resource_id,
    input.scope,
    projectId,
    input.root_path,
    input.platform_id,
    input.path,
    input.action,
    input.ownership_key,
    input.generated_hash,
    managedContainer,
    now,
    now,
  );

  return {
    id,
    resource_id: input.resource_id,
    scope: input.scope,
    project_id: projectId,
    root_path: input.root_path,
    platform_id: input.platform_id,
    path: input.path,
    action: input.action,
    ownership_key: input.ownership_key,
    generated_hash: input.generated_hash,
    managed_container: input.managed_container ?? false,
    created_at: now,
    updated_at: now,
  };
}

export function listMaterializationsForRoot(
  rootPath: string,
): ResourceMaterialization[] {
  return queryMaterializations(
    `SELECT * FROM resource_materializations
     WHERE root_path = ?
     ORDER BY path ASC`,
    [rootPath],
  ).map(rowToMaterialization);
}

export function listMaterializationsForRootPath(
  rootPath: string,
  relativePath: string,
): ResourceMaterialization[] {
  if (inStatusComputation()) {
    // A status computation never writes these rows, so one query per root
    // answers every per-path lookup it makes.
    const byPath = computationSlot(`materializations-by-path:${rootPath}`, () => {
      const map = new Map<string, ResourceMaterialization[]>();
      for (const row of queryMaterializations(
        `SELECT * FROM resource_materializations
         WHERE root_path = ?
         ORDER BY rowid ASC`,
        [rootPath],
      )) {
        const rows = map.get(row.path);
        if (rows) rows.push(rowToMaterialization(row));
        else map.set(row.path, [rowToMaterialization(row)]);
      }
      return map;
    });
    return [...(byPath.get(relativePath) ?? [])];
  }
  return queryMaterializations(
    `SELECT * FROM resource_materializations
     WHERE root_path = ?
       AND path = ?`,
    [rootPath, relativePath],
  ).map(rowToMaterialization);
}

export function deleteMaterializationsForRootPaths(
  rootPath: string,
  relativePaths: readonly string[],
): void {
  if (relativePaths.length === 0) {
    return;
  }
  const db = getDb();
  const stmt = db.prepare(
    `DELETE FROM resource_materializations
     WHERE root_path = ?
       AND path = ?`,
  );
  for (const relativePath of relativePaths) {
    stmt.run(rootPath, relativePath);
  }
}

export function listResourceMaterializations(
  resourceId: string,
): ResourceMaterialization[] {
  const db = getDb();
  const rows = db
    .prepare(
      `SELECT * FROM resource_materializations
       WHERE resource_id = ?
       ORDER BY created_at ASC`,
    )
    .all(resourceId) as ResourceMaterializationRow[];
  return rows.map(rowToMaterialization);
}

export function deleteResourceMaterializations(resourceId: string): number {
  const db = getDb();
  const result = db
    .prepare("DELETE FROM resource_materializations WHERE resource_id = ?")
    .run(resourceId);
  return result.changes;
}

export function replaceMaterializationsForPlatform(input: {
  scope: MaterializationScope;
  project_id?: string | null;
  root_path: string;
  platform_id: string;
  entries: Array<{
    resource_id: string;
    path: string;
    action: MaterializationAction;
    ownership_key: string;
    generated_hash: string;
    managed_container: boolean;
  }>;
}): void {
  const db = getDb();
  const projectId = input.project_id ?? null;
  const entries = input.entries.filter((entry) =>
    db.prepare("SELECT 1 as ok FROM resources WHERE id = ? LIMIT 1").get(entry.resource_id),
  );
  if (entries.length === 0 && input.entries.length > 0) {
    return;
  }

  db.prepare(
    `DELETE FROM resource_materializations
     WHERE scope = ?
       AND project_id IS ?
       AND root_path = ?
       AND platform_id = ?`,
  ).run(input.scope, projectId, input.root_path, input.platform_id);

  for (const entry of entries) {
    recordResourceMaterialization({
      resource_id: entry.resource_id,
      scope: input.scope,
      project_id: projectId,
      root_path: input.root_path,
      platform_id: input.platform_id,
      path: entry.path,
      action: entry.action,
      ownership_key: entry.ownership_key,
      generated_hash: entry.generated_hash,
      managed_container: entry.managed_container,
    });
  }
}
