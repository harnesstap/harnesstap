//! The port of `src/services/package-cache/host-plugin-view-policy.ts`: what host plugin cache
//! refreshes kept, replaced, added or found blocked in one command. The original keeps it in
//! module state; here it is a value the command owns and passes along.

use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::apply_summary::HostPluginView;

/// `KeptHostPluginViewReason`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum KeptHostPluginViewReason {
    Unmanaged,
    Modified,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptHostPluginViewFile {
    pub path: String,
    pub reason: KeptHostPluginViewReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub in_plugin: Option<bool>,
}

/// `KeptHostPluginViewFiles`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct KeptHostPluginViewFiles {
    pub home_root: String,
    pub host_view: String,
    pub canonical_dir: String,
    pub files: Vec<KeptHostPluginViewFile>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub already_reported: Option<bool>,
}

/// `ReplacedHostPluginViewFiles`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ReplacedHostPluginViewFiles {
    pub host_view: String,
    pub backup_id: String,
    pub files: Vec<String>,
    pub not_written_by_harness_tap: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub removed: Option<Vec<String>>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum BlockedKind {
    Folder,
    File,
    Link,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedHostPluginViewFile {
    pub path: String,
    pub blocked_by: String,
    pub kind: BlockedKind,
}

/// `BlockedHostPluginViewFiles`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct BlockedHostPluginViewFiles {
    pub host_view: String,
    pub files: Vec<BlockedHostPluginViewFile>,
}

/// The module state of `host-plugin-view-policy.ts`.
#[derive(Clone, Debug, Default)]
pub struct HostPluginViewPolicy {
    force_replace: bool,
    blocked: Vec<BlockedHostPluginViewFiles>,
    kept: Vec<KeptHostPluginViewFiles>,
    replaced: Vec<ReplacedHostPluginViewFiles>,
    /// `added`: a `Map<hostView, Set<path>>`, in insertion order.
    added: Vec<(String, Vec<String>)>,
}

impl HostPluginViewPolicy {
    /// `setHostPluginViewForceReplace`.
    pub fn set_force_replace(&mut self, force: bool) {
        self.force_replace = force;
    }

    /// `hostPluginViewForceReplace`.
    pub fn force_replace(&self) -> bool {
        self.force_replace
    }

    /// `recordKeptHostPluginViewFiles`: the latest refresh of a folder replaces an earlier one.
    pub fn record_kept(&mut self, entry: KeptHostPluginViewFiles) {
        let earlier = self
            .kept
            .iter()
            .position(|e| e.host_view == entry.host_view)
            .map(|i| self.kept.remove(i));
        let already_reported = entry.already_reported == Some(true)
            && earlier.is_none_or(|e| e.already_reported == Some(true));
        self.kept.push(KeptHostPluginViewFiles {
            already_reported: Some(already_reported),
            ..entry
        });
    }

    /// `recordReplacedHostPluginViewFiles`.
    pub fn record_replaced(&mut self, entry: ReplacedHostPluginViewFiles) {
        self.replaced.push(entry);
    }

    /// `recordAddedHostPluginViewFiles`.
    pub fn record_added(&mut self, host_view: &str, paths: &[String]) {
        if paths.is_empty() {
            return;
        }
        let index = match self.added.iter().position(|(v, _)| v == host_view) {
            Some(i) => i,
            None => {
                self.added.push((host_view.to_owned(), Vec::new()));
                self.added.len() - 1
            }
        };
        let files = &mut self.added[index].1;
        for path in paths {
            if !files.contains(path) {
                files.push(path.clone());
            }
        }
    }

    /// `recordBlockedHostPluginViewFiles`.
    pub fn record_blocked(&mut self, entry: BlockedHostPluginViewFiles) {
        self.blocked.retain(|e| e.host_view != entry.host_view);
        if !entry.files.is_empty() {
            self.blocked.push(entry);
        }
    }

    /// `takeBlockedHostPluginViewFiles`.
    pub fn take_blocked(&mut self) -> Vec<BlockedHostPluginViewFiles> {
        std::mem::take(&mut self.blocked)
    }

    /// `hasHostPluginViewNotices`.
    pub fn has_notices(&self) -> bool {
        !self.kept.is_empty()
            || !self.replaced.is_empty()
            || !self.blocked.is_empty()
            || !self.added.is_empty()
    }

    /// `hostPluginViewChangeCounts`: `(replaced, removed, added)`. Signed, as in the original,
    /// where an entry listing more removed files than files counts below zero.
    pub fn change_counts(&self) -> (i64, i64, i64) {
        let added: usize = self.added.iter().map(|(_, files)| files.len()).sum();
        let (mut replaced, mut removed) = (0i64, 0i64);
        for entry in &self.replaced {
            let removed_here = entry.removed.as_ref().map_or(0, Vec::len) as i64;
            removed += removed_here;
            replaced += entry.files.len() as i64 - removed_here;
        }
        (replaced, removed, added as i64)
    }

    /// `takeReplacedHostPluginViewFiles`: the added files drain with them.
    pub fn take_replaced(&mut self) -> Vec<ReplacedHostPluginViewFiles> {
        self.added.clear();
        std::mem::take(&mut self.replaced)
    }

    /// `pendingKeptHostPluginViewPaths`.
    pub fn pending_kept_paths(&self) -> Vec<String> {
        self.kept_paths(|e| e.already_reported != Some(true))
    }

    /// `allKeptHostPluginViewPaths`.
    pub fn all_kept_paths(&self) -> Vec<String> {
        self.kept_paths(|_| true)
    }

    fn kept_paths(&self, include: impl Fn(&KeptHostPluginViewFiles) -> bool) -> Vec<String> {
        self.kept
            .iter()
            .filter(|e| include(e))
            .flat_map(|entry| {
                let root = entry.home_root.trim_end_matches(['/', '\\']);
                let folder = entry.host_view.replace('\\', "/");
                let prefix = format!("{}/", root.replace('\\', "/"));
                let Some(rel) = folder.strip_prefix(&prefix) else {
                    return Vec::new();
                };
                let rel = rel.trim_end_matches('/');
                entry
                    .files
                    .iter()
                    .map(|f| format!("{rel}/{}", f.path.replace('\\', "/")))
                    .collect()
            })
            .collect()
    }

    /// `takeKeptHostPluginViewFiles`.
    pub fn take_kept(&mut self) -> Vec<KeptHostPluginViewFiles> {
        std::mem::take(&mut self.kept)
    }

    /// `hostPluginViewNoticesJson`.
    pub fn notices_json(&self) -> Value {
        let mut out = serde_json::Map::new();
        if !self.kept.is_empty() {
            let files: Vec<Value> = self
                .kept
                .iter()
                .flat_map(|e| {
                    e.files.iter().map(|f| {
                        json!({
                            "folder": e.host_view,
                            "path": f.path,
                            "reason": match f.reason {
                                KeptHostPluginViewReason::Modified => "changed_since_written",
                                KeptHostPluginViewReason::Unmanaged => "not_written_by_harnesstap",
                            },
                            "in_plugin": f.in_plugin != Some(false),
                        })
                    })
                })
                .collect();
            out.insert("kept_plugin_files".into(), Value::Array(files));
        }
        if !self.replaced.is_empty() {
            let entries: Vec<Value> = self
                .replaced
                .iter()
                .map(|e| {
                    json!({
                        "folder": e.host_view,
                        "files": e.files,
                        "not_written_by_harnesstap": e.not_written_by_harness_tap,
                        "backup_id": e.backup_id,
                    })
                })
                .collect();
            out.insert("replaced_plugin_files".into(), Value::Array(entries));
        }
        if !self.blocked.is_empty() {
            let files: Vec<Value> = self
                .blocked
                .iter()
                .flat_map(|e| {
                    e.files.iter().map(|f| {
                        json!({
                            "folder": e.host_view,
                            "path": f.path,
                            "blocked_by": f.blocked_by,
                            "kind": f.kind,
                        })
                    })
                })
                .collect();
            out.insert("blocked_plugin_files".into(), Value::Array(files));
        }
        Value::Object(out)
    }

    /// The four values `print-apply-summary.ts` reads, or a held error when the counts went
    /// below zero (an entry listing more removed files than files), which the summary type
    /// cannot carry.
    pub fn view(&self) -> Result<HostPluginView, String> {
        let (replaced, removed, added) = self.change_counts();
        let count = |n: i64| {
            usize::try_from(n).map_err(|_| {
                format!(
                    "Held: a host plugin refresh counted {n} files, which the summary cannot print"
                )
            })
        };
        Ok(HostPluginView {
            replaced: count(replaced)?,
            removed: count(removed)?,
            added: count(added)?,
            pending_kept: self.pending_kept_paths(),
            all_kept: self.all_kept_paths(),
            force_replace: self.force_replace,
        })
    }
}
