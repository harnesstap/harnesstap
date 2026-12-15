//! Replays the calls `make-fixtures.ts` recorded against the original's
//! plugin model and compares results, errors and the database they leave,
//! with ULIDs renamed in order of appearance.
//!
//! `Stand` is the same composition host the recorder swaps in (catalog, pin
//! cache, resource sync); resolution runs for real.

use db_rs::connection::Db;
use db_rs::schema::{InitializeSchemaOptions, initialize_schema};
use models_rs::resource::{Resource, map_resource_row};
use models_rs::{Clock, Ctx, Ids, Result, iso_from_millis};
use plugin_model_rs::claude_pins::{self, ClaudeHost, FsClaudeHost};
use plugin_model_rs::cloud_error::{self, CloudApiError, CloudFailure};
use plugin_model_rs::composition::{self, AddAttachment, CompositionHost};
use plugin_model_rs::dependency::{self, AddDependencyOptions};
use plugin_model_rs::extends;
use plugin_model_rs::git_constraint;
use plugin_model_rs::origin::{self, AuthoredCapability};
use plugin_model_rs::origin_locator;
use plugin_model_rs::resolve;
use plugin_model_rs::upstream::{self, PluginUpstream, UpstreamRow};
use plugin_model_rs::versioning;
use plugin_model_rs::*;
use resolve_rs::types::ResolveError;
use rusqlite::Connection;
use rusqlite::types::Value as Sql;
use serde_json::{Map, Value, json};
use std::cell::Cell;
use std::collections::HashMap;

struct StepClock(Cell<i64>);
impl Clock for StepClock {
    fn now_iso(&self) -> String {
        iso_from_millis(self.0.get())
    }
}

struct CountIds(Cell<u64>);
impl Ids for CountIds {
    fn ulid(&self) -> String {
        self.0.set(self.0.get() + 1);
        let n = u128::from(self.0.get()).wrapping_mul(0x9E37_79B9_7F4A_7C15_F39C_C060_5CED_C835);
        ulid::Ulid::from_parts(1_767_225_600_000 + self.0.get(), n).to_string()
    }
}

struct Stand;

thread_local! {
    static HOST_LOG: std::cell::RefCell<Vec<String>> = const { std::cell::RefCell::new(Vec::new()) };
}

fn host_log(entry: String) {
    HOST_LOG.with(|l| l.borrow_mut().push(entry));
}

impl CompositionHost for Stand {
    fn marketplace_catalog_warnings(&self, _dir: &str, marketplace: &str) -> Result<Vec<String>> {
        host_log(format!("warnings:{marketplace}"));
        Ok(if marketplace == "esc" {
            vec![
                composition::escaping_marketplace_source_warning("bad"),
                composition::escaping_marketplace_source_warning("twin"),
            ]
        } else {
            Vec::new()
        })
    }
    fn catalog_plugin_names(&self, _dir: &str, marketplace: &str) -> Result<Vec<String>> {
        host_log(format!("list:{marketplace}"));
        Ok(if marketplace == "esc" {
            vec!["twin".into(), "other".into()]
        } else {
            Vec::new()
        })
    }
    fn install_marketplace_pin_into_cache(
        &self,
        origin_ref: &str,
        version_constraint: &str,
        home_root: &str,
    ) -> Result<()> {
        let is_home = HOME_ROOT.with(|h| *h.borrow() == home_root);
        host_log(format!(
            "install:{origin_ref}:{version_constraint}:{is_home}"
        ));
        if origin_ref.starts_with("boom") {
            return Err("network down".into());
        }
        Ok(())
    }
    fn sync_plugin_resource(&self, _ctx: &Ctx, resource: &Resource) -> Result<()> {
        host_log(format!("sync:{}", resource.name));
        if resource.name.starts_with("nosync") {
            return Err(format!("cannot sync {}", resource.name));
        }
        Ok(())
    }
}

thread_local! {
    static HOME_ROOT: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// A plugin argument: an id to load, or a literal (missing fields defaulted).
fn plugin_arg(ctx: &Ctx, v: &Value) -> Result<Plugin> {
    if let Some(id) = v.as_str() {
        return get_plugin_by_id(ctx, id)?.ok_or_else(|| "undefined plugin".to_owned());
    }
    let mut full = json!({
        "id": "", "name": "", "version": "", "org_slug": "", "catalog_slug": "",
        "origin": "authored", "description": "", "tags": [], "dirty": false,
        "created_at": "", "updated_at": ""
    });
    for (k, val) in v.as_object().unwrap() {
        full[k] = val.clone();
    }
    from(&full)
}

/// `{ $cloud: [prefix, status, body?, header?] }`, `{ $error: message }`, or a thrown string.
fn cloud_arg(v: &Value) -> CloudFailure {
    if let Some(c) = v.get("$cloud").and_then(Value::as_array) {
        return CloudFailure::Api(Box::new(CloudApiError::new(
            c[0].as_str().unwrap(),
            c[1].as_u64().unwrap() as u16,
            c.get(2),
            c.get(3).and_then(Value::as_str),
        )));
    }
    if let Some(m) = v.get("$error").and_then(Value::as_str) {
        return CloudFailure::Other(m.to_owned());
    }
    CloudFailure::Other(v.as_str().unwrap().to_owned())
}

fn capability(v: &Value) -> AuthoredCapability {
    match v.as_str().unwrap() {
        "edit" => AuthoredCapability::Edit,
        "cut" => AuthoredCapability::Cut,
        "publish" => AuthoredCapability::Publish,
        _ => AuthoredCapability::Needs,
    }
}

fn resolve(v: &Value, results: &[Value]) -> Value {
    match v {
        Value::Array(items) => Value::Array(items.iter().map(|x| resolve(x, results)).collect()),
        Value::Object(o) if o.contains_key("$ref") => {
            let r = &o["$ref"];
            let at = r[0].as_i64().unwrap();
            let i = if at < 0 {
                results.len() as i64 + at
            } else {
                at
            };
            let mut v = &results[i as usize];
            let field = r[1].as_str().unwrap();
            if !field.is_empty() {
                for key in field.split('.') {
                    v = match v {
                        Value::Array(a) => &a[key.parse::<usize>().unwrap()],
                        other => &other[key],
                    };
                }
            }
            v.clone()
        }
        Value::Object(o) if o.contains_key("$undef") => Value::Null,
        Value::Object(o) => Value::Object(
            o.iter()
                .map(|(k, v)| (k.clone(), resolve(v, results)))
                .collect(),
        ),
        other => other.clone(),
    }
}

/// Whole floats as integers, as `JSON.stringify` prints them (depths are `f64`).
fn ints(v: Value) -> Value {
    match v {
        Value::Number(n) if n.is_f64() => {
            let f = n.as_f64().unwrap();
            if f.fract() == 0.0 && f.abs() < 9.1e15 {
                json!(f as i64)
            } else {
                Value::Number(n)
            }
        }
        Value::Array(a) => Value::Array(a.into_iter().map(ints).collect()),
        Value::Object(o) => Value::Object(o.into_iter().map(|(k, v)| (k, ints(v))).collect()),
        other => other,
    }
}

/// `{ result }`, or `{ error }` with the fields the error's class adds.
fn outcome<T: serde::Serialize>(r: std::result::Result<T, ResolveError>) -> Value {
    ints(match r {
        Ok(v) => json!({ "result": to_value(v) }),
        Err(ResolveError::Message(m)) => json!({ "error": { "name": "Error", "message": m } }),
        Err(ResolveError::Unsatisfiable(e)) => json!({ "error": to_value(*e) }),
        Err(ResolveError::SingletonConflict(e)) => json!({ "error": to_value(*e) }),
    })
}

fn locked_arg(v: Option<&Value>) -> Option<HashMap<String, String>> {
    v.and_then(Value::as_object).map(|m| {
        m.iter()
            .map(|(k, v)| (k.clone(), v.as_str().unwrap().to_owned()))
            .collect()
    })
}

fn to_value<T: serde::Serialize>(v: T) -> Value {
    serde_json::to_value(v).unwrap()
}

fn from<T: serde::de::DeserializeOwned>(v: &Value) -> Result<T> {
    if v.is_null() {
        return Err("undefined is not an object".to_owned());
    }
    serde_json::from_value(v.clone()).map_err(|e| e.to_string())
}

fn opt_str(v: Option<&Value>) -> Option<String> {
    v.and_then(Value::as_str).map(str::to_owned)
}

fn call(ctx: &Ctx, home: &str, f: &str, a: &[Value]) -> Result<Value> {
    let s = |i: usize| a.get(i).and_then(Value::as_str).unwrap_or_default();
    let o = |i: usize, k: &str| a.get(i).and_then(|v| v.get(k)).and_then(Value::as_str);
    let strs = |i: usize| -> Vec<String> {
        a[i].as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap().to_owned())
            .collect()
    };
    let scope = |i: usize| a.get(i).filter(|v| !v.is_null());
    Ok(match f {
        "resolveComposition" => outcome(resolve::resolve_composition(
            ctx,
            &strs(0),
            locked_arg(a.get(1)).as_ref(),
        )),
        "walkDependencyGraph" => outcome(resolve::walk_dependency_graph(
            ctx,
            s(0),
            locked_arg(a.get(1)).as_ref(),
        )),
        "getPluginOverrides" => to_value(resolve::get_plugin_overrides(ctx, s(0))?),
        "parsePluginSelector" => to_value(resolve::parse_plugin_selector(s(0))?),
        "isLocalFilesystemSource" => json!(resolve::is_local_filesystem_source(s(0))),
        "isFrozenPlugin" => json!(is_frozen_plugin(&from::<Plugin>(&a[0])?)),
        "mergePluginsById" => to_value(merge_plugins_by_id(ctx, &strs(0))?),
        "mergePluginsForApply" => to_value(apply_merge::merge_plugins_for_apply(ctx, &strs(0))?),
        "collectProfilePluginIds" => to_value(profile::collect_profile_plugin_ids(
            ctx,
            &plugin_arg(ctx, &a[0])?,
        )?),
        "createPlugin" => to_value(create_plugin(ctx, &from(&a[0])?)?),
        "stampPluginOrigin" => {
            stamp_plugin_origin(ctx, s(0), &from(&a[1])?)?;
            Value::Null
        }
        "assertNoFrozenWorkingVersion" => {
            assert_no_frozen_working_version(ctx, &from(&a[0])?, s(1))?;
            Value::Null
        }
        "bumpPluginWorkingVersion" => {
            bump_plugin_working_version(ctx, s(0), s(1))?;
            Value::Null
        }
        "updatePluginPublishedIdentity" => json!(update_plugin_published_identity(
            ctx,
            s(0),
            o(1, "org_slug").unwrap(),
            o(1, "catalog_slug").unwrap(),
            o(1, "version")
        )?),
        "updatePluginCatalogIdentity" => json!(update_plugin_catalog_identity(
            ctx,
            s(0),
            o(1, "org_slug").unwrap(),
            o(1, "catalog_slug").unwrap()
        )?),
        "parsePluginSelectorString" => to_value(parse_plugin_selector_string(s(0))),
        "getPluginById" => to_value(get_plugin_by_id(ctx, s(0))?),
        "recoverOriginLocator" => {
            let plugin = get_plugin_by_id(ctx, s(0))?.expect("a recorded plugin");
            to_value(origin_locator::recover_origin_locator(ctx, &plugin)?)
        }
        "parseOriginLocator" => to_value(origin_locator::parse_origin_locator(s(0))),
        "formatOriginLocator" => json!(origin_locator::format_origin_locator(&from(&a[0])?)),
        "splitGitLocator" => to_value(origin_locator::split_git_locator(s(0))),
        "listOriginUpdateCandidates" => {
            to_value(origin_locator::list_origin_update_candidates(ctx)?)
        }
        "selectOriginUpdateTarget" => {
            let plugins = strs(0)
                .iter()
                .map(|id| get_plugin_by_id(ctx, id).map(|p| p.expect("a recorded plugin")))
                .collect::<Result<Vec<_>>>()?;
            to_value(origin_locator::select_origin_update_target(ctx, &plugins)?)
        }
        "getPlugin" => to_value(get_plugin(ctx, s(0))?),
        "getPluginByName" => to_value(get_plugin_by_name(
            ctx,
            s(0),
            a.get(1).and_then(Value::as_str),
        )?),
        "getPluginByPublishedIdentity" => to_value(get_plugin_by_published_identity(
            ctx,
            o(0, "name").unwrap(),
            o(0, "version").unwrap(),
            o(0, "org"),
            o(0, "catalog"),
        )?),
        "getPluginByCatalogVersion" => {
            to_value(get_plugin_by_catalog_version(ctx, s(0), s(1), s(2))?)
        }
        "findPluginForCatalogInstall" => to_value(find_plugin_for_catalog_install(
            ctx,
            o(0, "org").unwrap(),
            o(0, "catalog").unwrap(),
            o(0, "pluginSlug").unwrap(),
            o(0, "version").unwrap(),
        )?),
        "listLatestPublishedPluginsBySlug" => {
            to_value(list_latest_published_plugins_by_slug(ctx, s(0))?)
        }
        "formatPublishedPluginSelector" => json!(format_published_plugin_selector(
            o(0, "org_slug").unwrap(),
            o(0, "catalog_slug").unwrap(),
            o(0, "name").unwrap(),
            o(0, "version").unwrap()
        )),
        "isSamePublishedPluginIdentity" => {
            let p = &a[0];
            json!(
                p["org_slug"] == a[1]["org_slug"]
                    && p["catalog_slug"] == a[1]["catalog_slug"]
                    && p["name"] == a[1]["plugin_slug"]
            )
        }
        "listPlugins" => to_value(list_plugins(ctx)?),
        "listPluginsAttachingResource" => to_value(list_plugins_attaching_resource(ctx, s(0))?),
        "deletePlugin" => json!(delete_plugin(ctx, s(0))?),
        "addResourceToPlugin" => {
            add_resource_to_plugin(ctx, s(0), s(1), scope(2))?;
            Value::Null
        }
        "setPluginResourceHarnessScope" => {
            set_plugin_resource_harness_scope(ctx, s(0), s(1), &a[2])?;
            Value::Null
        }
        "getPluginResourceHarnessScope" => get_plugin_resource_harness_scope(ctx, s(0), s(1))?,
        "removeResourceFromPlugin" => {
            remove_resource_from_plugin(ctx, s(0), s(1))?;
            Value::Null
        }
        "setPluginResourceOrder" => {
            set_plugin_resource_order(ctx, s(0), &strs(1))?;
            Value::Null
        }
        "touchPluginUpdatedAt" => {
            touch_plugin_updated_at(ctx, s(0))?;
            Value::Null
        }
        "getPluginResources" => to_value(get_plugin_resources(ctx, s(0))?),
        "ensurePluginClaudeMarketplace" => json!(ensure_plugin_claude_marketplace(
            ctx,
            &from(&a[0])?,
            s(1),
            &a[2]
        )?),
        "syncClaudeMarketplacePluginsAfterAdd" => {
            sync_claude_marketplace_plugins_after_add(ctx, &from(&a[0])?, s(1), s(2))?;
            Value::Null
        }
        "syncClaudeMarketplacePluginsAfterRemove" => {
            sync_claude_marketplace_plugins_after_remove(ctx, &from(&a[0])?, s(1))?;
            Value::Null
        }
        "addDependencyToPlugin" => {
            add_dependency_to_plugin(ctx, s(0), s(1), s(2))?;
            Value::Null
        }
        "listPluginDependencies" => to_value(list_plugin_dependencies(ctx, s(0))?),
        "removeDependencyFromPlugin" => {
            json!(remove_dependency_from_plugin(ctx, s(0), s(1))?)
        }
        "setPluginDefaultEnvironment" => {
            json!(set_plugin_default_environment(ctx, s(0), a[1].as_str())?)
        }
        "setPluginTags" => json!(set_plugin_tags(ctx, s(0), &strs(1))?),
        "setPluginApName" => json!(set_plugin_ap_name(ctx, s(0), s(1))?),
        "setPluginSpecMetadata" => {
            set_plugin_spec_metadata(ctx, s(0), &from(&a[1])?)?;
            Value::Null
        }
        "readPluginOpaqueExtensions" => Value::Object(read_plugin_opaque_extensions(ctx, s(0))?),
        "resolveApName" => json!(resolve_ap_name(o(0, "name").unwrap(), o(0, "ap_name"))),
        "updatePluginName" => json!(update_plugin_name(ctx, s(0), s(1))?),
        "updatePluginDescription" => json!(update_plugin_description(ctx, s(0), s(1))?),
        "createPluginFromSources" => to_value(create_plugin_from_sources(ctx, &from(&a[0])?)?),
        "resolvePluginSelector" => to_value(resolve_plugin_selector(ctx, s(0))?),
        "listPluginVersions" => to_value(list_plugin_versions(ctx, s(0))?),
        "upstreamFromRow" => {
            let row = UpstreamRow {
                upstream_kind: opt_str(a[0].get("upstream_kind")),
                upstream_ref: opt_str(a[0].get("upstream_ref")),
                upstream_version_at_link: opt_str(a[0].get("upstream_version_at_link")),
                upstream_plugin_id: opt_str(a[0].get("upstream_plugin_id")),
            };
            let (up, id) = upstream::upstream_from_row(&row);
            let mut out = Map::new();
            if let Some(up) = up {
                out.insert("upstream".into(), to_value(up));
            }
            if let Some(id) = id {
                out.insert("upstream_plugin_id".into(), json!(id));
            }
            Value::Object(out)
        }
        "isCatalogUpstreamRef" => json!(upstream::is_catalog_upstream_ref(s(0))),
        "upstreamRange" => json!(upstream::upstream_range(s(0))),
        "buildUpstream" => to_value(upstream::build_upstream(s(0), s(1), s(2))),
        "upstreamRefBase" => json!(upstream::upstream_ref_base(s(0))),
        "formatUpstreamLabel" => json!(upstream::format_upstream_label(&from(&a[0])?)),
        "exportableUpstream" => {
            let up: Option<PluginUpstream> = if a[0].is_null() {
                None
            } else {
                Some(from(&a[0])?)
            };
            to_value(upstream::exportable_upstream(up.as_ref()))
        }
        "parseUpstream" => to_value(upstream::parse_upstream(&a[0])),
        "setPluginUpstream" => {
            upstream::set_plugin_upstream(ctx, s(0), &from(&a[1])?, s(2))?;
            Value::Null
        }
        "isValidApName" => json!(name::is_valid_ap_name(s(0))),
        "isValidAgentSkillName" => json!(name::is_valid_agent_skill_name(s(0))),
        "slugifyAgentSkillName" => json!(name::slugify_agent_skill_name(s(0))),
        "slugifyApName" => json!(name::slugify_ap_name(s(0))),
        "formatPluginVersionLabel" => json!(versioning::format_plugin_version_label(
            s(0),
            a[1].as_bool().unwrap()
        )),
        "listPluginVersionHistory" => to_value(versioning::list_plugin_version_history(ctx, s(0))?),
        "markPluginClean" => {
            versioning::mark_plugin_clean(ctx, s(0))?;
            Value::Null
        }
        "markPluginDirty" => {
            versioning::mark_plugin_dirty(ctx, s(0))?;
            Value::Null
        }
        "cutPluginVersion" => to_value(versioning::cut_plugin_version(
            ctx,
            o(0, "pluginId").unwrap(),
            o(0, "newVersion").unwrap(),
        )?),
        "assertPluginsCleanForShare" => {
            versioning::assert_plugins_clean_for_share(&from::<Vec<Plugin>>(&a[0])?)?;
            Value::Null
        }
        "getFrozenResolvedSet" => versioning::get_frozen_resolved_set(ctx, s(0))?,
        "formatPluginRollbackConfirmMessage" => {
            json!(versioning::format_plugin_rollback_confirm_message(
                o(0, "headVersion").unwrap(),
                o(0, "frozenVersion").unwrap(),
                a[0]["dirty"].as_bool().unwrap(),
            ))
        }
        "rollbackPluginVersion" => to_value(versioning::rollback_plugin_version(
            ctx,
            o(0, "selector").unwrap(),
            o(0, "toVersion").unwrap(),
        )?),
        "getPluginOrigin" => json!(origin::get_plugin_origin(ctx, s(0))?),
        "setPluginOrigin" => {
            origin::set_plugin_origin(ctx, s(0), s(1))?;
            Value::Null
        }
        "assertAuthored" => {
            origin::assert_authored(ctx, s(0), capability(&a[1]))?;
            Value::Null
        }
        "assertSyncable" => {
            origin::assert_syncable(ctx, s(0))?;
            Value::Null
        }
        "parseDependencyRef" => to_value(dependency::parse_dependency_ref(s(0))),
        "ensureDependencyResource" => to_value(dependency::ensure_dependency_resource(
            ctx,
            s(0),
            o(1, "versionConstraint"),
            o(1, "portable"),
        )?),
        "addDependency" => {
            let opts = AddDependencyOptions {
                version_constraint: o(2, "versionConstraint"),
                embed_on_export: a.get(2).is_some_and(|v| v["embedOnExport"] == true),
                mark_dirty: a.get(2).and_then(|v| v["markDirty"].as_bool()),
            };
            to_value(dependency::add_dependency(ctx, s(0), s(1), &opts)?)
        }
        "dependenciesFromResources" => to_value(dependency::dependencies_from_resources(&from::<
            Vec<AttachedResource>,
        >(
            &a[0]
        )?)),
        "listDependencies" => to_value(dependency::list_dependencies(ctx, s(0))?),
        "removeDependency" => json!(dependency::remove_dependency(ctx, s(0), s(1))?),
        "parseExcludeEntry" => to_value(extends::parse_exclude_entry(s(0))?),
        "normalizeExcludeEntries" => json!(extends::normalize_exclude_entries(&strs(0))?),
        "listPluginExcludes" => json!(extends::list_plugin_excludes(ctx, s(0))?),
        "writePluginExcludes" => json!(extends::write_plugin_excludes(ctx, s(0), &strs(1))?),
        "setPluginExcludes" => json!(extends::set_plugin_excludes(ctx, s(0), &strs(1))?),
        "resolveUpstreamParent" => to_value(extends::resolve_upstream_parent(
            ctx,
            &plugin_arg(ctx, &a[0])?,
            a.get(1).is_some_and(|o| o["includeSelf"] == true),
        )?),
        "parentMissingError" => json!(extends::parent_missing_error(&plugin_arg(ctx, &a[0])?)),
        "listInheritedItems" => to_value(extends::list_inherited_items(ctx, s(0))?),
        "listComposedItems" => to_value(extends::list_composed_items(ctx, s(0))?),
        "getComposedPluginResources" => {
            to_value(extends::get_composed_plugin_resources(ctx, s(0))?)
        }
        "listComposedDependencies" => to_value(extends::list_composed_dependencies(ctx, s(0))?),
        "catalogUpstreamBase" => to_value(extends::catalog_upstream_base(&plugin_arg(ctx, &a[0])?)),
        "portableUpstream" => to_value(extends::portable_upstream(ctx, &plugin_arg(ctx, &a[0])?)?),
        "parseExcludeList" => json!(extends::parse_exclude_list(&a[0])),
        "assertNoExtendsCycle" => {
            extends::assert_no_extends_cycle(
                ctx,
                &plugin_arg(ctx, &a[0])?,
                &from(&a[1])?,
                a.get(2).and_then(Value::as_str),
            )?;
            Value::Null
        }
        "assertParentPublished" => {
            extends::assert_parent_published(ctx, &plugin_arg(ctx, &a[0])?)?;
            Value::Null
        }
        "cloudPublishErrorMessage" => to_value(extends::cloud_publish_error_message(
            &plugin_arg(ctx, &a[0])?,
            &cloud_arg(&a[1]),
        )),
        "upstreamUnpublishedFromCloud" => to_value(extends::upstream_unpublished_from_cloud(
            &plugin_arg(ctx, &a[0])?,
            s(1),
        )),
        "parseCloudErrorBody" => to_value(cloud_error::parse_cloud_error_body(
            a.first(),
            a.get(1).and_then(Value::as_str),
        )),
        "parseCloudErrorText" => to_value(cloud_error::parse_cloud_error_text(s(0))),
        "cloudApiError" => match cloud_arg(&a[0]) {
            CloudFailure::Api(e) => {
                json!({ "message": e.message, "status": e.status, "detail": to_value(e.detail) })
            }
            CloudFailure::Other(_) => unreachable!(),
        },
        "cloudErrorDetail" => to_value(cloud_error::cloud_error_detail(&cloud_arg(&a[0]))),
        "__query" => {
            let mut stmt = ctx.db.conn.prepare(s(0)).unwrap();
            let n = stmt.column_count();
            let rows: Vec<Value> = stmt
                .query_map([], |row| {
                    (0..n)
                        .map(|i| {
                            Ok(match row.get::<_, Sql>(i)? {
                                Sql::Null => Value::Null,
                                Sql::Integer(v) => json!(v),
                                Sql::Real(v) => json!(v),
                                Sql::Text(t) => json!(t),
                                Sql::Blob(_) => json!("<blob>"),
                            })
                        })
                        .collect::<rusqlite::Result<Vec<_>>>()
                        .map(Value::Array)
                })
                .unwrap()
                .collect::<rusqlite::Result<_>>()
                .unwrap();
            Value::Array(rows)
        }
        "resolveClaudeInstallRefCandidates" => json!(
            claude_pins::resolve_claude_install_ref_candidates(&FsClaudeHost, s(0), home)?
        ),
        "resolveCatalogPluginMarketplaceBootstrap" => Value::Array(
            claude_pins::resolve_catalog_plugin_marketplace_bootstrap(s(0))
                .into_iter()
                .map(|(name, repo)| json!({ "name": name, "repo": repo }))
                .collect(),
        ),
        "resolveClaudeEnabledPluginRef" => json!(claude_pins::resolve_claude_enabled_plugin_ref(
            &FsClaudeHost,
            s(0),
            home
        )?),
        "findInstalledRefForCatalogPin" => to_value(
            claude_pins::find_installed_ref_for_catalog_pin(&FsClaudeHost, s(0), home, a.get(1))?,
        ),
        "claudeConfigFromPluginPins" => to_value(claude_pins::claude_config_from_plugin_pins(
            &FsClaudeHost,
            &from::<Vec<PluginPin>>(&a[0])?,
            home,
        )?),
        "listInstalledRefScopes" => Value::Array(
            FsClaudeHost
                .installed_ref_scopes(home)?
                .into_iter()
                .map(|(r, scope)| match scope {
                    Some(scope) => json!({ "ref": r, "scope": scope }),
                    None => json!({ "ref": r }),
                })
                .collect(),
        ),
        "listConfiguredMarketplaceNames" => json!(FsClaudeHost.configured_marketplace_names(home)?),
        "marketplaceHasPlugin" => json!(
            FsClaudeHost
                .marketplace_plugin_names(home, s(0))?
                .is_some_and(|n| n.contains(s(1)))
        ),
        "__throws" => json!(call(ctx, home, s(0), &a[1..]).is_err()),
        "__writeFile" => {
            let path = std::path::Path::new(home).join(s(0));
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, s(1)).unwrap();
            Value::Null
        }
        "__mkdir" => {
            std::fs::create_dir_all(std::path::Path::new(home).join(s(0))).unwrap();
            Value::Null
        }
        "__rm" => {
            let path = std::path::Path::new(home).join(s(0));
            if path.is_dir() {
                std::fs::remove_dir_all(path).unwrap();
            } else if path.exists() {
                std::fs::remove_file(path).unwrap();
            }
            Value::Null
        }
        "parseGitDependencyConstraint" => to_value(
            git_constraint::parse_git_dependency_constraint(a[0].as_str())?,
        ),
        "isGitRefConstraint" => json!(git_constraint::is_git_ref_constraint(a[0].as_str())),
        "isValidGitRefName" => json!(git_constraint::is_valid_git_ref_name(s(0))),
        "isFullCommitSha" => json!(git_constraint::is_full_commit_sha(s(0))),
        "gitPinFetchRef" => to_value(git_constraint::git_pin_fetch_ref(
            &git_constraint::parse_git_dependency_constraint(Some(s(0)))?,
        )),
        "isCompositionResourceType" => json!(composition::is_composition_resource_type(s(0))),
        "pluginResourceNamespace" => json!(composition::plugin_resource_namespace(
            &composition::PluginRefIdentity {
                name: a[0]["name"].as_str().unwrap().into(),
                namespace: a[0]["namespace"].as_str().unwrap().into(),
                origin_ref: a[0]["origin_ref"].as_str().unwrap().into(),
            },
            a.get(1).and_then(Value::as_str),
        )),
        "formatPluginRef" => {
            let name = a[0]["$res"].as_str().unwrap();
            let resource = ctx
                .db
                .conn
                .query_row("SELECT * FROM resources WHERE name = ?", [name], |r| {
                    map_resource_row(ctx, r)
                })
                .unwrap();
            json!(composition::format_plugin_ref(&resource))
        }
        "findPluginResourceByPin" => to_value(composition::find_plugin_resource_by_pin(
            ctx,
            s(0),
            a.get(1).and_then(Value::as_str),
        )?),
        "compositionParsePluginRef" => to_value(composition::parse_plugin_ref(s(0))),
        "ensurePluginResource" => to_value(composition::ensure_plugin_resource(
            ctx,
            s(0),
            o(1, "versionConstraint"),
            o(1, "portable"),
        )?),
        "listAttachedPluginPins" => to_value(composition::list_attached_plugin_pins(ctx, s(0))?),
        "attachPluginPinToPlugin" => {
            composition::attach_plugin_pin_to_plugin(
                ctx,
                s(0),
                s(1),
                s(2),
                a.get(3).is_some_and(|v| v["embedOnExport"] == true),
                a.get(3).and_then(|v| v["markDirty"].as_bool()),
            )?;
            Value::Null
        }
        "detachPluginPinFromPlugin" => {
            composition::detach_plugin_pin_from_plugin(ctx, s(0), s(1))?;
            Value::Null
        }
        "listAttachedPluginRefs" => Value::Array(
            composition::list_attached_plugin_refs(ctx, s(0))?
                .into_iter()
                .map(|r| {
                    json!({
                        "dependency_name": r.dependency_name,
                        "version_constraint": r.version_constraint,
                        "resource": to_value(r.resource),
                    })
                })
                .collect(),
        ),
        "attachCompositionResource" => {
            let resource = ctx
                .db
                .conn
                .query_row("SELECT * FROM resources WHERE id = ?", [s(1)], |r| {
                    map_resource_row(ctx, r)
                })
                .unwrap();
            composition::attach_composition_resource(ctx, s(0), &resource)?;
            Value::Null
        }
        "resolveAttachmentType" => {
            match composition::resolve_attachment_type(s(0), a.get(1).and_then(Value::as_str)) {
                Ok(t) => json!(t),
                Err(e) if e.starts_with("Attachment type required") => {
                    let hints = composition::attachment_type_required_hints(
                        s(0),
                        a.get(2).and_then(|c| c["pluginName"].as_str()),
                    );
                    return Err(format!("{e} | {}", hints.join(" | ")));
                }
                Err(e) => return Err(e),
            }
        }
        "attachmentTypeRequiredHints" => json!(composition::attachment_type_required_hints(
            s(0),
            a.get(1).and_then(Value::as_str),
        )),
        "validatePluginAttachmentType" => to_value(composition::validate_plugin_attachment_type(
            a.first().and_then(Value::as_str),
        )?),
        "addPluginAttachment" => {
            let input = &a[0];
            let plugin = plugin_arg(ctx, &input["plugin"])?;
            json!(composition::add_plugin_attachment(
                ctx,
                &Stand,
                &plugin,
                &AddAttachment {
                    selector: input["selector"].as_str().unwrap(),
                    resource_type: input["type"].as_str(),
                    version: input["version"].as_str(),
                    embed: input["embed"] == true,
                    sync: input["sync"] == true,
                },
            )?)
        }
        "removePluginAttachment" => {
            let input = &a[0];
            let plugin = plugin_arg(ctx, &input["plugin"])?;
            let (message, removed) = composition::remove_plugin_attachment(
                ctx,
                &plugin,
                input["selector"].as_str().unwrap(),
                input["type"].as_str(),
            )?;
            json!({ "removed": removed, "message": message })
        }
        "findMarketplacePluginNameCollision" => to_value(
            composition::find_marketplace_plugin_name_collision(ctx, s(0))?,
        ),
        "assertNoMarketplacePluginNameCollision" => {
            composition::assert_no_marketplace_plugin_name_collision(ctx, s(0))?;
            Value::Null
        }
        "__hostLog" => json!(HOST_LOG.with(|l| std::mem::take(&mut *l.borrow_mut()))),
        "__writeConfig" => {
            std::fs::write(std::path::Path::new(home).join("config.json"), s(0)).unwrap();
            Value::Null
        }
        "__exec" => {
            ctx.db.exec(s(0))?;
            Value::Null
        }
        other => panic!("no Rust counterpart for {other}"),
    })
}

fn dump(conn: &Connection) -> Value {
    let mut out = Map::new();
    let tables: Vec<String> = conn
        .prepare("SELECT name FROM sqlite_master WHERE type = 'table' ORDER BY name")
        .unwrap()
        .query_map([], |r| r.get(0))
        .unwrap()
        .collect::<rusqlite::Result<_>>()
        .unwrap();
    for name in tables.into_iter().filter(|n| n != "schema_version") {
        let mut stmt = conn
            .prepare(&format!("SELECT * FROM \"{name}\" ORDER BY rowid"))
            .unwrap();
        let cols: Vec<String> = stmt.column_names().iter().map(|c| c.to_string()).collect();
        let rows: Vec<Value> = stmt
            .query_map([], |row| {
                let mut m = Map::new();
                for (i, c) in cols.iter().enumerate() {
                    let v = match row.get::<_, Sql>(i)? {
                        Sql::Null => Value::Null,
                        Sql::Integer(n) => json!(n),
                        Sql::Real(f) => json!(f),
                        Sql::Text(t) => json!(t),
                        Sql::Blob(_) => json!("<blob>"),
                    };
                    m.insert(c.clone(), v);
                }
                Ok(Value::Object(m))
            })
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap();
        if !rows.is_empty() {
            out.insert(name, Value::Array(rows));
        }
    }
    Value::Object(out)
}

/// Sorted keys, then ULIDs renamed `<id1>`, `<id2>` in order of appearance
/// and the random part of ephemeral root names masked.
fn normalize(v: &Value) -> String {
    fn sort(v: &Value) -> Value {
        match v {
            Value::Object(o) => {
                let mut keys: Vec<&String> = o.keys().collect();
                keys.sort();
                Value::Object(keys.into_iter().map(|k| (k.clone(), sort(&o[k]))).collect())
            }
            Value::Array(a) => Value::Array(a.iter().map(sort).collect()),
            other => other.clone(),
        }
    }
    // The six random characters of an ephemeral root's name.
    let ephemeral = regex::Regex::new(r"(__ht_ephemeral_root__\d+_)[0-9a-z]*").unwrap();
    let sorted = sort(v).to_string();
    let text = ephemeral.replace_all(&sorted, "${1}<random>");
    let re = regex::Regex::new(r"\b[0-9A-HJKMNP-TV-Z]{26}\b").unwrap();
    let mut seen: Vec<String> = Vec::new();
    re.replace_all(&text, |c: &regex::Captures| {
        let id = c[0].to_owned();
        let n = seen.iter().position(|x| *x == id).unwrap_or_else(|| {
            seen.push(id);
            seen.len() - 1
        });
        format!("<id{}>", n + 1)
    })
    .into_owned()
}

#[test]
fn plugin_model_matches_the_original() {
    let fixture: Value = serde_json::from_str(include_str!("fixtures/plugin-model.json")).unwrap();
    let setup = fixture["setup"].as_str().unwrap();
    let base = 1_767_225_600_000_i64;
    let mut failures = Vec::new();
    let mut calls = 0;
    for scenario in fixture["scenarios"].as_array().unwrap() {
        let name = scenario["name"].as_str().unwrap();
        let home_dir = std::env::temp_dir().join(format!(
            "plugin-model-rs-{}-{}",
            std::process::id(),
            name.replace(' ', "-")
        ));
        std::fs::create_dir_all(&home_dir).unwrap();
        let home = home_dir.to_string_lossy().into_owned();
        HOME_ROOT.with(|h| *h.borrow_mut() = home.clone());
        HOST_LOG.with(|l| l.borrow_mut().clear());
        let env = {
            let home = home.clone();
            move |k: &str| matches!(k, "HARNESSTAP_HOME" | "HOME").then(|| home.clone())
        };
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("PRAGMA foreign_keys = ON").unwrap();
        initialize_schema(&conn, InitializeSchemaOptions::default()).unwrap();
        conn.execute_batch(setup).unwrap();
        let db = Db::from_connection(conn, ":memory:");
        let clock = StepClock(Cell::new(base));
        let ids = CountIds(Cell::new(0));
        let ctx = Ctx {
            db: &db,
            env: &env,
            clock: &clock,
            ids: &ids,
        };
        let mut results: Vec<Value> = Vec::new();
        let mut actual_calls = Vec::new();
        let mut expected_calls = Vec::new();
        for (i, c) in scenario["calls"].as_array().unwrap().iter().enumerate() {
            calls += 1;
            clock.0.set(base + i as i64 * 1000);
            let args = resolve(&c["args"], &results);
            let f = c["fn"].as_str().unwrap();
            match call(&ctx, &home, f, args.as_array().unwrap()) {
                Ok(v) => {
                    actual_calls.push(json!({ "i": i, "fn": f, "result": v }));
                    results.push(v);
                }
                Err(e) => {
                    actual_calls.push(json!({ "i": i, "fn": f, "error": e }));
                    results.push(Value::Null);
                }
            }
            let mut expected = json!({ "i": i, "fn": f });
            if let Some(e) = c.get("error") {
                expected["error"] = e.clone();
            } else {
                expected["result"] = c["result"].clone();
            }
            expected_calls.push(expected);
        }
        for (a, e) in actual_calls.iter().zip(&expected_calls) {
            if a != e && normalize(a) != normalize(e) {
                failures.push(format!("{name}:\n  actual:   {a}\n  expected: {e}"));
                break;
            }
        }
        let actual = normalize(&json!({ "calls": actual_calls, "dump": dump(&db.conn) }));
        let expected = normalize(&json!({ "calls": expected_calls, "dump": scenario["dump"] }));
        if actual != expected && !failures.iter().any(|f| f.starts_with(&format!("{name}:"))) {
            let at = actual
                .bytes()
                .zip(expected.bytes())
                .position(|(x, y)| x != y)
                .unwrap_or(0);
            let from = at.saturating_sub(150);
            failures.push(format!(
                "{name}: differs at {at}\n  actual:   {}\n  expected: {}",
                &actual[from..(at + 150).min(actual.len())],
                &expected[from..(at + 150).min(expected.len())]
            ));
        }
        let _ = std::fs::remove_dir_all(&home_dir);
    }
    assert!(
        failures.is_empty(),
        "{} failures\n{}",
        failures.len(),
        failures.join("\n\n")
    );
    assert!(calls > 1800, "{calls} calls");
}
