//! `history [path]` (`handleHistoryCommand` in `src/cli/commands/project.ts`). Like the
//! original it opens the database first (which creates it). Hands back: a git-origin project
//! (`migratePathProjectToOrigin` is not ported) and the human table of a project with
//! snapshots (`formatRelativeTime` reads the clock).

use std::path::Path;

use harness_rs::project_identity::{Identity, find_project_for_root, resolve_project_identity};
use models_rs::snapshot::list_snapshots;
use serde_json::{Value, json};

use super::harness::{ctx as model_ctx, open};
use super::scan::library;
use super::targets::resolve_user_path;
use super::{Ctx, Format, Printed, fail, output_format, print_json};
use crate::commander::ActionCall;

/// `history [path]`.
pub(super) fn history(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let host = ctx.host;
    let format = match output_format(call) {
        Ok(f) => f,
        Err(printed) => {
            open(host)?;
            return Some(printed);
        }
    };
    let arg = call.args.first().and_then(Value::as_str).unwrap_or(".");
    let cwd = host.cwd()?;
    let env = |name: &str| host.var(name);
    let home = plugin_model_rs::claude_pins::resolve_home_root(&env);
    let root = resolve_user_path(arg, &home, &cwd);
    if !Path::new(&root).exists() {
        open(host)?;
        return Some(fail(&format!("Directory not found: {arg}."), &[]));
    }
    let identity = resolve_project_identity(&cwd, &root);
    if identity == Identity::Origin {
        return None;
    }
    library(ctx, |db| {
        let model = model_ctx(db, &env);
        let project = find_project_for_root(&model, &identity)?.ok()?;
        let snapshots = match &project {
            Some(p) => list_snapshots(&model, &p.id).ok()?,
            None => Vec::new(),
        };
        let out = match format {
            Format::Json if snapshots.is_empty() => print_json(&json!({ "snapshots": [] })),
            Format::Json => print_json(&Value::Array(
                snapshots
                    .iter()
                    .map(|s| json!({ "id": s.id, "created_at": s.created_at, "label": s.label }))
                    .collect(),
            )),
            Format::Human if project.is_none() => {
                let mut out = Printed::styled();
                out.warn("No project record found. Run `ht scan` first.");
                out
            }
            Format::Human if snapshots.is_empty() => {
                let mut out = Printed::styled();
                out.info("No snapshots found.");
                out
            }
            Format::Human => return None,
        };
        ctx.answers(out.themed).then_some(out)
    })
}
