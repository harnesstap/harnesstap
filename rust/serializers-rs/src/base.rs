//! `src/platforms/base-serializer.ts`: the helpers every platform serializer
//! shares. Reads only; the files it returns are written by the apply engine.
//! Resources, resource inputs and serialized files are JSON objects, as the
//! library stores and the callers receive them.

use crate::js::{
    JsResult, dirname, frontmatter_error, join, js_from_json, js_string, js_truthy, relative,
};
use frontmatter_rs::{FrontmatterError, JsValue, parse_frontmatter, stringify};
use platforms_rs::{PlatformDefinition, PlatformPaths};
use serde_json::{Map, Value, json};
use serializer_services_rs::agent_bridge::{AgentInput, normalize_agent_input};
use serializer_services_rs::mcp_target::filter_mcp_servers_for_target_path;
use serializer_services_rs::merge_skill_markdown::merge_skill_markdown;
use serializer_services_rs::skill_command_metadata::{
    ScanSkillCommandMetadataInput, scan_skill_command_metadata_resources,
};
use std::path::Path;

/// `SerializerTarget`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum SerializerTarget {
    #[default]
    Project,
    Global,
}

/// The `SerializeOptions` fields the shared helpers read; `None` is `undefined`.
#[derive(Clone, Copy, Default)]
pub struct SerializeOptions<'a> {
    pub target: Option<SerializerTarget>,
    pub skill_source_root: Option<&'a str>,
    pub project_root: Option<&'a str>,
    pub merge_live_skill_markdown: Option<bool>,
    /// `surfaceWarnings`: where a serializer reports a shared config it left alone.
    pub surface_warnings: Option<&'a std::cell::RefCell<Vec<Value>>>,
    /// `managedEntryRecords`: per shared config path, what HarnessTap last added to its lists.
    pub managed_entry_records: Option<&'a Map<String, Value>>,
    /// `skillCursorMode`: how Cursor emits skills (`"agents-skills"` when unset).
    pub skill_cursor_mode: Option<&'a str>,
    /// Where `${PLUGIN_DATA}` is recorded. Apply passes its own connection; a serializer
    /// called on its own leaves this unset.
    pub plugin_data_dirs: Option<&'a dyn host_plugins_rs::spec_emit::PluginDataDirs>,
}

impl SerializeOptions<'_> {
    /// `options.managedEntryRecords?.[path]`: the record saved for a shared config.
    pub fn managed_entry_record(&self, path: &str) -> Option<&Map<String, Value>> {
        self.managed_entry_records?.get(path)?.as_object()
    }
}

/// A frontmatter read: `data` as the parser returns it, and the body.
pub type Parsed = (JsValue, String);

/// A skill folder's `SKILL.md`: the folder, the file, its text and its frontmatter data.
struct SkillFile {
    entry_path: String,
    skill_md: String,
    raw: String,
    data: JsValue,
}

/// `BaseSerializer`: a platform id and its definition.
#[derive(Clone, Copy, Debug)]
pub struct BaseSerializer {
    pub platform_id: &'static str,
    pub platform: &'static PlatformDefinition,
}

fn str_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

impl BaseSerializer {
    /// The serializer for a registered platform.
    pub fn for_platform(platform_id: &'static str) -> Option<Self> {
        platforms_rs::get_platform(platform_id).map(|platform| Self {
            platform_id,
            platform,
        })
    }

    // ── Filesystem helpers ──

    /// `readFile`: the file as UTF-8 (invalid bytes as U+FFFD), `None` when it cannot be read.
    pub fn read_file(&self, path: &str) -> Option<String> {
        std::fs::read(path)
            .ok()
            .map(|bytes| String::from_utf8_lossy(&bytes).into_owned())
    }

    /// `fileExists`: `existsSync`, following links.
    pub fn file_exists(&self, path: &str) -> bool {
        Path::new(path).exists()
    }

    /// `listDir`: the names in the current [`emit_rs::listing`] order, empty on any error.
    pub fn list_dir(&self, path: &str) -> Vec<String> {
        let Ok(entries) = std::fs::read_dir(path) else {
            return Vec::new();
        };
        let mut names: Vec<Vec<u8>> = entries
            .filter_map(Result::ok)
            .map(|e| e.file_name().into_encoded_bytes())
            .collect();
        emit_rs::listing::arrange(&mut names, Vec::as_slice);
        names
            .iter()
            .map(|n| String::from_utf8_lossy(n).into_owned())
            .collect()
    }

    /// `isDirectory`: `statSync` (following links), `false` on any error.
    pub fn is_directory(&self, path: &str) -> bool {
        std::fs::metadata(path).is_ok_and(|m| m.is_dir())
    }

    /// `relativePath`: `path.relative`.
    pub fn relative_path(&self, project_root: &str, file_path: &str) -> String {
        relative(project_root, file_path)
    }

    /// `resolveHomePath`: a `~/` path (or any other) under the home root.
    pub fn resolve_home_path(&self, home_root: &str, configured: &str) -> String {
        join(&[
            home_root,
            configured.strip_prefix("~/").unwrap_or(configured),
        ])
    }

    /// `getTargetPaths`.
    pub fn get_target_paths(&self, target: SerializerTarget) -> &'static PlatformPaths {
        match target {
            SerializerTarget::Global => &self.platform.global_paths,
            SerializerTarget::Project => &self.platform.project_paths,
        }
    }

    /// `mcpServersForTarget`: the MCP servers that belong on this harness MCP path.
    pub fn mcp_servers_for_target<'a>(
        &self,
        resources: &'a [Value],
        target_mcp_path: Option<&str>,
    ) -> JsResult<Vec<&'a Value>> {
        filter_mcp_servers_for_target_path(resources, target_mcp_path, "", Some(self.platform_id))
    }

    /// `toTargetRelativePath`: a global `~/` path loses its `~/`.
    pub fn to_target_relative_path(
        &self,
        configured: Option<&str>,
        target: SerializerTarget,
    ) -> Option<String> {
        let configured = configured.filter(|c| !c.is_empty())?;
        Some(match (target, configured.strip_prefix("~/")) {
            (SerializerTarget::Global, Some(rest)) => rest.to_owned(),
            _ => configured.to_owned(),
        })
    }

    /// `prefixedRelativePath`: the path from `root_path` under `prefix` (one trailing `/` dropped).
    pub fn prefixed_relative_path(&self, root_path: &str, file_path: &str, prefix: &str) -> String {
        let relative_path = relative(root_path, file_path);
        let prefix = prefix.strip_suffix('/').unwrap_or(prefix);
        if relative_path.is_empty() {
            prefix.to_owned()
        } else {
            format!("{prefix}/{relative_path}")
        }
    }

    // ── Frontmatter helpers ──

    /// `parseFrontmatter`.
    pub fn parse_frontmatter(&self, content: &str) -> JsResult<Parsed> {
        parse_frontmatter(content)
            .map(|file| (file.data, file.content))
            .map_err(frontmatter_error)
    }

    /// `tryParseFrontmatter`: `None` when the parse throws, or when a text that
    /// starts with `---` comes back unchanged (malformed frontmatter). Only what
    /// the port cannot reproduce (`Unsupported`) is an error.
    pub fn try_parse_frontmatter(&self, content: &str) -> JsResult<Option<Parsed>> {
        match parse_frontmatter(content) {
            Ok(file) if content.starts_with("---") && file.content == content => Ok(None),
            Ok(file) => Ok(Some((file.data, file.content))),
            Err(e @ FrontmatterError::Unsupported(_)) => Err(frontmatter_error(e)),
            Err(_) => Ok(None),
        }
    }

    /// `emitFrontmatter`: `matter.stringify` of the fields that are not
    /// `undefined`, `null` or `""`; the content alone when none is left.
    pub fn emit_frontmatter(&self, data: &[(String, JsValue)], content: &str) -> JsResult<String> {
        let non_empty: Vec<(String, JsValue)> = data
            .iter()
            .filter(|(_, v)| {
                !matches!(v, JsValue::Undefined | JsValue::Null)
                    && !matches!(v, JsValue::String(s) if s.is_empty())
            })
            .cloned()
            .collect();
        if non_empty.is_empty() {
            return Ok(content.to_owned());
        }
        stringify(content, &JsValue::Object(non_empty)).map_err(frontmatter_error)
    }

    // ── Resource builder helpers ──

    /// `makeResource`: a `ResourceCreateInput`.
    pub fn make_resource(
        &self,
        resource_type: &str,
        name: Value,
        content: &str,
        source: &str,
        metadata: Value,
        description: Value,
    ) -> Value {
        json!({
            "type": resource_type,
            "name": name,
            "description": description,
            "content": content,
            "metadata": metadata,
            "source": source,
        })
    }

    /// `scanAgentFilesAt`: agent files with one of `extensions` in a folder
    /// shown as `display_path` (which must end in `/`).
    pub fn scan_agent_files_at(
        &self,
        full_path: &str,
        display_path: &str,
        extensions: &[&str],
    ) -> JsResult<Vec<Value>> {
        let mut resources = Vec::new();
        if !display_path.ends_with('/') {
            return Ok(resources);
        }
        for file in self.list_dir(full_path) {
            if !extensions.iter().any(|ext| file.ends_with(ext)) {
                continue;
            }
            let Some(raw) = self
                .read_file(&join(&[full_path, &file]))
                .filter(|r| !r.is_empty())
            else {
                continue;
            };
            let source = format!("{display_path}{file}");
            let fallback_name = agent_fallback_name(&file);
            let normalized = normalize_agent_input(&AgentInput {
                name: fallback_name,
                description: None,
                content: &raw,
                metadata: None,
                source: &source,
            })
            // It throws only for a non-string `metadata.wire_format`, and no metadata is
            // passed here.
            .ok()
            .flatten();
            resources.push(match normalized {
                Some(agent) => self.make_resource(
                    "agent",
                    Value::from(agent.name),
                    &raw,
                    &source,
                    agent.metadata,
                    Value::from(agent.description),
                ),
                None => self.make_resource(
                    "agent",
                    Value::from(fallback_name),
                    &raw,
                    &source,
                    json!({}),
                    Value::from(""),
                ),
            });
        }
        Ok(resources)
    }

    /// The `SKILL.md` of a skill folder in `full_path`, read and parsed; `None`
    /// when the entry is no such folder, the file is empty, or it does not parse.
    fn read_skill(&self, full_path: &str, entry: &str) -> JsResult<Option<SkillFile>> {
        let entry_path = join(&[full_path, entry]);
        let skill_md = join(&[&entry_path, "SKILL.md"]);
        // The original also checks `fileExists(skillMd)`; `readFile` returns nothing for a
        // missing file, so that check is left out.
        if !self.is_directory(&entry_path) {
            return Ok(None);
        }
        let Some(raw) = self.read_file(&skill_md).filter(|r| !r.is_empty()) else {
            return Ok(None);
        };
        Ok(self
            .try_parse_frontmatter(&raw)?
            .map(|(data, _)| SkillFile {
                entry_path,
                skill_md,
                raw,
                data,
            }))
    }

    /// `scanSkillsDir`: the skills under `project_root/skills_dir`, then the
    /// commands each skill's `scripts/command-metadata.json` declares.
    pub fn scan_skills_dir(&self, project_root: &str, skills_dir: &str) -> JsResult<Vec<Value>> {
        let full_path = join(&[project_root, skills_dir]);
        let source_prefix = skills_dir.strip_suffix('/').unwrap_or(skills_dir);
        let mut resources = self.scan_skills_dir_at(&full_path, source_prefix)?;
        if !self.is_directory(&full_path) {
            return Ok(resources);
        }
        for entry in self.list_dir(&full_path) {
            let Some(SkillFile {
                entry_path, data, ..
            }) = self.read_skill(&full_path, &entry)?
            else {
                continue;
            };
            let (skill_name, raw_name) = match data.get("name") {
                Some(name) if js_truthy(name) => (js_string(name), name.to_json()),
                _ => (entry.clone(), Value::String(entry.clone())),
            };
            let relative_path = |root: &str, file: &str| relative(root, file);
            let mut commands =
                scan_skill_command_metadata_resources(&ScanSkillCommandMetadataInput {
                    skill_dir: &entry_path,
                    skill_name: &skill_name,
                    root_path: project_root,
                    relative_path: &relative_path,
                    imported_from: None,
                })?;
            // The original keeps the front-matter value itself (a date or a list stays one)
            // in `metadata.skill_name`; names and text use its string form.
            for command in &mut commands {
                command["metadata"]["skill_name"] = raw_name.clone();
            }
            resources.extend(commands);
        }
        Ok(resources)
    }

    /// `scanSkillsDirAt`: one skill per folder holding a `SKILL.md` that parses.
    pub fn scan_skills_dir_at(&self, full_path: &str, source_prefix: &str) -> JsResult<Vec<Value>> {
        if !self.is_directory(full_path) {
            return Ok(Vec::new());
        }
        let mut resources = Vec::new();
        for entry in self.list_dir(full_path) {
            let Some(SkillFile {
                entry_path,
                skill_md,
                raw,
                data,
            }) = self.read_skill(full_path, &entry)?
            else {
                continue;
            };
            let field = |key: &str, fallback: &str| match data.get(key) {
                Some(value) if js_truthy(value) => value.to_json(),
                _ => Value::from(fallback),
            };
            resources.push(self.make_resource(
                "skill",
                field("name", &entry),
                &raw,
                &self.prefixed_relative_path(full_path, &skill_md, source_prefix),
                skill_metadata_json(&entry_path),
                field("description", ""),
            ));
        }
        Ok(resources)
    }

    /// `appendUniqueSkills`: skills whose name was not seen yet, in order.
    pub fn append_unique_skills(
        &self,
        resources: &mut Vec<Value>,
        seen_skill_names: &mut Vec<Value>,
        incoming: Vec<Value>,
    ) {
        for resource in incoming {
            if resource.get("type").and_then(Value::as_str) != Some("skill") {
                continue;
            }
            let name = resource.get("name").cloned().unwrap_or(Value::Null);
            if seen_skill_names
                .iter()
                .any(|seen| same_value_zero(seen, &name))
            {
                continue;
            }
            seen_skill_names.push(name);
            resources.push(resource);
        }
    }

    /// `resolveSkillSourceDir`: the folder of the resource's `SKILL.md` under
    /// `source_root`, with its `source` as written, then with `\` as `/` and no `~/`.
    pub fn resolve_skill_source_dir(&self, source: &str, source_root: &str) -> Option<String> {
        let slashed = source.replace('\\', "/");
        let relative_source = slashed.strip_prefix("~/").unwrap_or(&slashed);
        [
            dirname(&join(&[source_root, source])),
            dirname(&join(&[source_root, relative_source])),
        ]
        .into_iter()
        .find(|dir| self.file_exists(&join(&[dir, "SKILL.md"])))
    }

    /// `emitSkillWithAuxiliary`: the skill's `SKILL.md` (merged over the live
    /// one unless asked not to), then the companion files of its source folder.
    pub fn emit_skill_with_auxiliary(
        &self,
        resource: &Value,
        skill_md_path: &str,
        options: &SerializeOptions,
    ) -> JsResult<Vec<Value>> {
        let content = str_field(resource, "content");
        let generated = if content.starts_with("---") {
            content.to_owned()
        } else {
            let field = |key: &str| resource.get(key).map_or(JsValue::Undefined, js_from_json);
            self.emit_frontmatter(
                &[
                    ("name".to_owned(), field("name")),
                    ("description".to_owned(), field("description")),
                ],
                content,
            )?
        };
        let skill_content = if options.merge_live_skill_markdown == Some(false) {
            generated
        } else {
            let live = options
                .project_root
                .filter(|r| !r.is_empty())
                .and_then(|root| self.read_file(&join(&[root, skill_md_path])));
            merge_skill_markdown(live.as_deref(), &generated).map_err(frontmatter_error)?
        };
        let mut files = vec![json!({ "path": skill_md_path, "content": skill_content })];
        let source = str_field(resource, "source");
        let Some(source_skill_dir) = [options.skill_source_root, options.project_root]
            .into_iter()
            .flatten()
            .filter(|root| !root.is_empty())
            .find_map(|root| self.resolve_skill_source_dir(source, root))
        else {
            return Ok(files);
        };
        let target_prefix = skill_md_path
            .strip_suffix("/SKILL.md")
            .unwrap_or(skill_md_path);
        for file in apm_rs::skill_auxiliary::emit_skill_auxiliary_files(
            Path::new(&source_skill_dir),
            target_prefix,
        ) {
            let mut out = Map::new();
            out.insert("path".into(), Value::from(file.path));
            out.insert("content".into(), Value::from(file.content.content));
            if let Some(encoding) = file.content.encoding {
                out.insert("encoding".into(), Value::from(encoding));
            }
            out.insert("mode".into(), Value::from(file.mode));
            files.push(Value::Object(out));
        }
        Ok(files)
    }
}

/// The agent's name from its file name: `.agent.md`, `.agent.toml`, `.md` or `.toml` dropped.
fn agent_fallback_name(file: &str) -> &str {
    for suffix in [".agent.md", ".agent.toml", ".md", ".toml"] {
        if let Some(stem) = file.strip_suffix(suffix) {
            return stem;
        }
    }
    file
}

/// `skillMetadataFromDir` as its JSON object (empty lists left out).
fn skill_metadata_json(skill_dir: &str) -> Value {
    let metadata = apm_rs::skill_auxiliary::skill_metadata_from_dir(Path::new(skill_dir));
    let mut out = Map::new();
    for (key, list) in [
        ("scripts", metadata.scripts),
        ("references", metadata.references),
        ("companions", metadata.companions),
    ] {
        if let Some(list) = list {
            out.insert(key.into(), Value::from(list));
        }
    }
    Value::Object(out)
}

/// `Set.has` for names read from different files: primitives by value; objects never match.
pub(crate) fn same_value_zero(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::String(x), Value::String(y)) => x == y,
        (Value::Number(x), Value::Number(y)) => x.as_f64() == y.as_f64(),
        _ => false,
    }
}
