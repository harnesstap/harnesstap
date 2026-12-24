//! `profile add-resource|add-all-resources|commit-resource|remove-resource|restore-file|file-diff`
//! (`src/cli/handlers/profile-live-files.ts`): the arguments and the output; the work is the
//! sidecar's handler.

use models_rs::services::resource_selector::parse_resource_selector;
use serde_json::{Map, Value, json};

use super::harness::open;
use super::mcp::{undriven, undriven_lines};
use super::plugin::{count, first_arg};
use super::prompt::{Asked, confirm, left};
use super::resource::wizard;
use super::sidecar::{Reply, call as request, encoded};
use super::{Ctx, Format, Printed, fail, opt_str, output_format, print_json, uncolored};
use crate::commander::ActionCall;

/// `missingRequiredArg(name, command)`.
fn missing(arg: &str, command: &str) -> Printed {
    fail(
        &format!("missing required argument '{arg}'"),
        &[&format!("Run ht {command} --help to see the options.")],
    )
}

fn trimmed<'a>(call: &'a ActionCall, key: &str) -> Option<&'a str> {
    opt_str(call, key)
        .map(emit_rs::js::trim)
        .filter(|s| !s.is_empty())
}

/// `requireTypeNameSelector`.
fn selector(call: &ActionCall, command: &str) -> Result<(String, String), Printed> {
    let parsed = parse_resource_selector(opt_str(call, "selector").unwrap_or_default());
    match parsed.type_filter() {
        Some(kind) if !emit_rs::js::trim(&parsed.name).is_empty() => {
            Ok((kind.to_owned(), parsed.name.clone()))
        }
        _ => Err(missing("selector", command)),
    }
}

/// `requireLiveScope`, as the request body's fields.
fn scope(call: &ActionCall, ctx: &Ctx, command: &str) -> Result<Map<String, Value>, Printed> {
    let mut body = Map::new();
    let scope = match opt_str(call, "scope") {
        Some(scope @ ("home" | "project")) => scope,
        _ => return Err(missing("scope", command)),
    };
    body.insert("scope".to_owned(), scope.into());
    if scope == "project" {
        let project = trimmed(call, "project").ok_or_else(|| missing("project", command))?;
        let project = ctx.resolve(project).unwrap_or_else(|| project.to_owned());
        body.insert("projectPath".to_owned(), project.into());
    }
    if let Some(harness) = trimmed(call, "harness") {
        body.insert("harness".to_owned(), harness.into());
    }
    Ok(body)
}

fn with_selector(body: &mut Map<String, Value>, (kind, name): &(String, String)) {
    body.insert("resourceType".to_owned(), kind.as_str().into());
    body.insert("resourceName".to_owned(), name.as_str().into());
}

/// `confirmOrRefuse`: `Ok` to go on, else what the run prints. `None` when nobody can be asked.
fn gate(call: &ActionCall, ctx: &Ctx, json: bool, question: &str) -> Option<Result<(), Printed>> {
    if call.opts().get("yes") == Some(&Value::Bool(true)) {
        return Some(Ok(()));
    }
    if !wizard(ctx, json) {
        let mut out = Printed::styled();
        out.hint("Pass -y to confirm.");
        out.code = 1;
        return Some(Err(out));
    }
    Some(match confirm(ctx, &undriven(question), false)? {
        Asked::Answer(true) => Ok(()),
        Asked::Answer(false) | Asked::Left => Err(left()),
    })
}

/// Checks the arguments with `prepare`, asks its question, runs the profile's `verb` route and
/// prints the answer with `print`.
fn run(
    call: &ActionCall,
    ctx: &Ctx,
    verb: &str,
    prepare: impl FnOnce(&str) -> Result<(Map<String, Value>, Option<String>), Printed>,
    print: impl FnOnce(&str, &Value, bool) -> Printed,
) -> Option<Printed> {
    let name = first_arg(call)?;
    open(ctx.host)?;
    let json = match output_format(call) {
        Ok(format) => matches!(format, Format::Json),
        Err(printed) => return Some(printed),
    };
    let (body, question) = match prepare(&format!("profile {verb}")) {
        Ok(prepared) => prepared,
        Err(printed) => return Some(printed),
    };
    if let Some(question) = question
        && let Err(printed) = gate(call, ctx, json, &question)?
    {
        return Some(printed);
    }
    if !ctx.answers(!json && uncolored()) {
        return None;
    }
    if matches!(name, "." | "..") {
        return Some(fail(&format!("Profile not found: {name}"), &[]));
    }
    let target = format!("/v1/profiles/{}/{verb}", encoded(name));
    Some(
        match request(ctx, "POST", &target, Some(&Value::Object(body)))? {
            Reply::Ok(answer) => print(name, &answer, json),
            Reply::Refused { message, .. } => fail(&undriven_lines(&message), &[]),
        },
    )
}

/// `ui.success(message)` alone, or `json`.
fn done(as_json: bool, json: impl FnOnce() -> Value, message: impl FnOnce() -> String) -> Printed {
    if as_json {
        return print_json(&json());
    }
    let mut out = Printed::styled();
    out.success(&undriven(&message()));
    out
}

pub(super) fn add_resource(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let command = "profile add-resource";
    let (prepared, label) = match selector(call, command) {
        Ok(picked) => {
            let body = scope(call, ctx, command).map(|mut body| {
                with_selector(&mut body, &picked);
                (body, None)
            });
            (body, format!("{}:{}", picked.0, picked.1))
        }
        Err(printed) => (Err(printed), String::new()),
    };
    run(
        call,
        ctx,
        "add-resource",
        |_| prepared,
        |name, answer, json| {
            done(
                json,
                || json!({ "resource": answer["resource"] }),
                || format!("Added {label} to profile {name}."),
            )
        },
    )
}

pub(super) fn add_all_resources(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(
        call,
        ctx,
        "add-all-resources",
        |command| Ok((scope(call, ctx, command)?, None)),
        |name, answer, json| {
            let n = answer["added_count"].as_u64().unwrap_or_default();
            done(
                json,
                || answer.clone(),
                || format!("Added {} to profile {name}.", count(n as usize, "resource")),
            )
        },
    )
}

pub(super) fn commit_resource(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let path = trimmed(call, "path");
    let picks = trimmed(call, "selector").is_some();
    let prepare = |command: &str| {
        let mut body = scope(call, ctx, command)?;
        if path.is_none() && !picks {
            return Err(missing("path", command));
        }
        let mut label = String::new();
        if picks {
            let picked = selector(call, command)?;
            with_selector(&mut body, &picked);
            label = format!("{}:{}", picked.0, picked.1);
        }
        if let Some(path) = path {
            body.insert("path".to_owned(), path.into());
            label = path.to_owned();
        }
        Ok((body, label))
    };
    let (prepared, label) = match prepare("profile commit-resource") {
        Ok((body, label)) => (Ok((body, None)), label),
        Err(printed) => (Err(printed), String::new()),
    };
    let json_of = |answer: &Value| {
        if path.is_none() {
            return json!({ "resource": answer["resource"] });
        }
        let resources = match answer.get("resources") {
            Some(resources) => resources.clone(),
            None => match &answer["resource"] {
                Value::Null => json!([]),
                resource => json!([resource]),
            },
        };
        json!({ "resource": resources[0], "resources": resources })
    };
    run(
        call,
        ctx,
        "commit-resource",
        |_| prepared,
        |name, answer, json| {
            done(
                json,
                || json_of(answer),
                || format!("Committed {label} into profile {name}."),
            )
        },
    )
}

pub(super) fn remove_resource(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let name = first_arg(call)?;
    let (prepared, label) = match selector(call, "profile remove-resource") {
        Ok(picked) => {
            let mut body = Map::new();
            with_selector(&mut body, &picked);
            if let Some(id) = trimmed(call, "pluginId") {
                body.insert("pluginId".to_owned(), id.into());
            }
            let label = format!("{}:{}", picked.0, picked.1);
            let question = format!("Remove {label} from profile {name}?");
            (Ok((body, Some(question))), label)
        }
        Err(printed) => (Err(printed), String::new()),
    };
    run(
        call,
        ctx,
        "remove-resource",
        |_| prepared,
        |name, answer, json| {
            done(
                json,
                || json!({ "resource": answer["resource"] }),
                || format!("Removed {label} from profile {name}."),
            )
        },
    )
}

/// The scope and `--path`, required by both file commands.
fn file_body(
    call: &ActionCall,
    ctx: &Ctx,
    command: &str,
) -> Result<(Map<String, Value>, String), Printed> {
    let mut body = scope(call, ctx, command)?;
    let path = trimmed(call, "path").ok_or_else(|| missing("path", command))?;
    body.insert("path".to_owned(), path.into());
    Ok((body, path.to_owned()))
}

pub(super) fn restore_file(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(
        call,
        ctx,
        "restore-file",
        |command| {
            let (body, path) = file_body(call, ctx, command)?;
            let question = format!(
                "Overwrite {path} with the profile version? Live edits cannot be restored."
            );
            Ok((body, Some(question)))
        },
        |_, answer, json| {
            done(
                json,
                || answer.clone(),
                || format!("Restored {}.", answer["path"].as_str().unwrap_or_default()),
            )
        },
    )
}

pub(super) fn file_diff(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    run(
        call,
        ctx,
        "file-diff",
        |command| Ok((file_body(call, ctx, command)?.0, None)),
        |_, answer, json| {
            let text = |key: &str| answer[key].as_str().unwrap_or_default();
            if json {
                return print_json(&json!({
                    "path": answer["path"],
                    "absolute_path": answer["absolute_path"],
                    "expected": answer["expected"],
                    "current": answer["current"],
                }));
            }
            let mut out = Printed::styled();
            out.log(&undriven_lines(&unified_diff(
                text("path"),
                text("current"),
                text("expected"),
            )));
            out
        },
    )
}

#[derive(Clone, Copy, PartialEq)]
enum Op {
    Equal,
    Insert,
    Delete,
}

/// `computeOps`: the longest common subsequence, a removal first where both ways are as long.
/// Equal lines at both ends are matched first, so only what is between them is compared.
fn ops<'a>(old: &[&'a str], new: &[&'a str]) -> Vec<(Op, &'a str)> {
    let start = old.iter().zip(new).take_while(|(a, b)| a == b).count();
    let (old_rest, new_rest) = (&old[start..], &new[start..]);
    let mut out: Vec<_> = old[..start].iter().map(|l| (Op::Equal, *l)).collect();
    let (m, n) = (old_rest.len(), new_rest.len());
    let at = |i: usize, j: usize| i * (n + 1) + j;
    let mut longest = vec![0u32; (m + 1) * (n + 1)];
    for i in (0..m).rev() {
        for j in (0..n).rev() {
            longest[at(i, j)] = if old_rest[i] == new_rest[j] {
                longest[at(i + 1, j + 1)] + 1
            } else {
                longest[at(i + 1, j)].max(longest[at(i, j + 1)])
            };
        }
    }
    let (mut i, mut j) = (0, 0);
    while i < m || j < n {
        if i < m && j < n && old_rest[i] == new_rest[j] {
            out.push((Op::Equal, old_rest[i]));
            i += 1;
            j += 1;
        } else if j == n || (i < m && longest[at(i + 1, j)] >= longest[at(i, j + 1)]) {
            out.push((Op::Delete, old_rest[i]));
            i += 1;
        } else {
            out.push((Op::Insert, new_rest[j]));
            j += 1;
        }
    }
    out
}

/// `buildUnifiedDiffLines(path, from, to)`, joined.
fn unified_diff(path: &str, from: &str, to: &str) -> String {
    fn lines(text: &str) -> Vec<&str> {
        match text {
            "" => Vec::new(),
            _ => text
                .strip_suffix('\n')
                .unwrap_or(text)
                .split('\n')
                .collect(),
        }
    }
    const CONTEXT: usize = 3;
    let ops = ops(&lines(from), &lines(to));
    if ops.iter().all(|(op, _)| *op == Op::Equal) {
        return "(no content differences)".to_owned();
    }
    // Every change, and what lies within three equal lines of one.
    let mut shown = vec![false; ops.len()];
    let mut mark = |order: &mut dyn Iterator<Item = usize>| {
        let mut equal_left = 0;
        for i in order {
            if ops[i].0 != Op::Equal {
                equal_left = CONTEXT;
                shown[i] = true;
            } else if equal_left > 0 {
                equal_left -= 1;
                shown[i] = true;
            }
        }
    };
    mark(&mut (0..ops.len()));
    mark(&mut (0..ops.len()).rev());

    let mut out = vec![
        format!("--- live/{path}"),
        format!("+++ after-apply/{path}"),
    ];
    let (mut old_line, mut new_line, mut i) = (1, 1, 0);
    while i < ops.len() {
        let (old_start, new_start, first) = (old_line, new_line, i);
        let mut body = Vec::new();
        while i < ops.len() && shown[i] == shown[first] {
            let (op, line) = ops[i];
            old_line += usize::from(op != Op::Insert);
            new_line += usize::from(op != Op::Delete);
            let sign = match op {
                Op::Equal => ' ',
                Op::Delete => '-',
                Op::Insert => '+',
            };
            body.push(format!("{sign}{line}"));
            i += 1;
        }
        if shown[first] {
            out.push(format!(
                "@@ -{old_start},{} +{new_start},{} @@",
                old_line - old_start,
                new_line - new_start
            ));
            out.append(&mut body);
        }
    }
    out.join("\n")
}

#[cfg(test)]
mod tests {
    use super::unified_diff;

    #[test]
    fn a_diff_shows_three_lines_around_each_change() {
        let from = "1\n2\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n";
        let to = "1\nb\n3\n4\n5\n6\n7\n8\n9\n10\n11\n12\n13\n";
        assert_eq!(
            unified_diff("a.md", from, to),
            "--- live/a.md\n+++ after-apply/a.md\n@@ -1,5 +1,5 @@\n 1\n-2\n+b\n 3\n 4\n 5\n\
             @@ -10,3 +10,4 @@\n 10\n 11\n 12\n+13"
        );
        assert_eq!(unified_diff("a.md", from, from), "(no content differences)");
        assert_eq!(
            unified_diff("n", "", "x"),
            "--- live/n\n+++ after-apply/n\n@@ -1,0 +1,1 @@\n+x"
        );
    }
}
