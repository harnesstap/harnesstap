//! `plugin validate` (`handlePluginValidateCommand`) and the hidden `plugin validate-package`
//! (`handlePluginValidatePackageCommand`). Neither opens the library or writes. Hands back an
//! invalid `--format` and, in `validate-package --verbose`, the errors of the package itself (a
//! stack, or `$schema` lines before them; the original refuses that package too). What only this port refuses is an error here, verbose or not: the
//! original would call the package valid (ADR-021). Text a package holds is printed with its
//! control and direction characters written out.

use apm_bundle_rs::ap_package::{
    ApPackageValidation, LoadedSpecPackage, REFUSED, RejectedApPackage, load_spec_package_path,
    validate_ap_package_path,
};
use serde_json::{Map, Value, json};

use super::mcp::{undriven, undriven_lines};
use super::plugin::{first_arg, strict_format};
use super::plugin_check::{refusal, unsafe_servers};
use super::{Ctx, Format, Printed, fail, opt_str, print_json};
use crate::commander::ActionCall;

const SPEC: &str = "1.0.0";

/// `isVerboseMode`.
fn verbose(ctx: &Ctx) -> bool {
    ctx.args.iter().any(|a| a == "-v" || a == "--verbose")
}

/// `emptyReport({ ok: false, rejected, reported })`.
fn rejected_json(rejected: &RejectedApPackage) -> Value {
    json!({
        "spec": SPEC,
        "loaded": { "skills": [], "mcpServers": [] },
        "skipped": [],
        "reported": reported_json(&rejected.reported),
        "ok": false,
        "rejected": rejected.message,
    })
}

fn reported_json(reported: &[(String, String)]) -> Value {
    let entry = |(field, message): &(String, String)| json!({ "field": field, "message": message });
    reported.iter().map(entry).collect()
}

fn loaded_json(loaded: &LoadedSpecPackage) -> Value {
    let report = &loaded.report;
    let mut out = Map::new();
    let mut set = |key: &str, value: Value| out.insert(key.to_owned(), value);
    set("spec", json!(SPEC));
    set("ok", json!(true));
    set("name", json!(loaded.name));
    set("version", json!(loaded.version));
    if let Some(declared) = &report.declared_version {
        set("declaredVersion", json!(declared));
    }
    set(
        "loaded",
        json!({ "skills": report.loaded_skills, "mcpServers": report.loaded_mcp_servers }),
    );
    let skipped = report.skipped.iter().map(
        |s| json!({ "component": s.component, "name": s.name, "path": s.path, "reason": s.reason }),
    );
    set("skipped", skipped.collect());
    set("reported", reported_json(&report.reported));
    if let Some(reason) = &report.mcp_disabled {
        set("mcpDisabled", json!(reason));
    }
    Value::Object(out)
}

fn loaded_text(loaded: &LoadedSpecPackage) -> Printed {
    let report = &loaded.report;
    let list = |names: &[String]| match names.join(", ") {
        names if names.is_empty() => "(none)".to_owned(),
        names => undriven(&names),
    };
    let mut out = Printed::styled();
    out.success(&undriven(&format!("{}@{}", loaded.name, loaded.version)));
    out.info(&format!("skills: {}", list(&report.loaded_skills)));
    out.info(&format!(
        "mcp servers: {}",
        list(&report.loaded_mcp_servers)
    ));
    for s in &report.skipped {
        let line = format!("skipped {} {}: {}", s.component, s.name, s.reason);
        out.warn(&undriven(&line));
    }
    for (field, message) in &report.reported {
        out.warn(&undriven(&format!("{field}: {message}")));
    }
    if let Some(reason) = &report.mcp_disabled {
        out.warn(&undriven(&format!("MCP disabled: {reason}")));
    }
    out
}

/// `plugin validate <file>`.
pub(super) fn validate(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = strict_format(call)?;
    let spec = opt_str(call, "spec").unwrap_or(SPEC);
    let loaded = if spec == SPEC {
        load_spec_package_path(&ctx.resolve(first_arg(call)?)?)
    } else {
        Err(RejectedApPackage {
            schema_notice: None,
            message: format!(
                "unsupported Agent Plugins version {spec} (this HarnessTap version reads {SPEC})"
            ),
            reported: Vec::new(),
        })
    };
    let mut out = match (&loaded, format) {
        (Ok(loaded), Format::Json) => print_json(&loaded_json(loaded)),
        (Ok(loaded), Format::Human) => loaded_text(loaded),
        (Err(rejected), Format::Json) => print_json(&rejected_json(rejected)),
        (Err(rejected), Format::Human) => {
            let mut out = Printed::styled();
            out.danger(&undriven_lines(&rejected.message));
            out
        }
    };
    let line = match &loaded {
        Ok(loaded) => &loaded.schema_notice,
        Err(rejected) => {
            out.code = 1;
            &rejected.schema_notice
        }
    };
    notice(&mut out, ctx, line.as_deref(), 1);
    ctx.answers(out.themed).then_some(out)
}

/// What `withDefaultedApSchema` writes to stderr under `--verbose`, each time it is called.
fn notice(out: &mut Printed, ctx: &Ctx, line: Option<&str>, times: usize) {
    if let Some(line) = line.filter(|_| verbose(ctx)) {
        out.stderr.insert_str(0, &format!("{line}\n").repeat(times));
    }
}

/// `plugin validate-package <file>`.
pub(super) fn validate_package(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let format = strict_format(call)?;
    let strict = call.opts_with_globals().get("strict") == Some(&Value::Bool(true));
    let path = ctx.resolve(first_arg(call)?)?;
    let valid = validate_ap_package_path(&path, strict)
        .map_err(|e| refusal(&e))
        .and_then(|valid| match unsafe_servers(&valid.package) {
            Some(message) => Err(message),
            None => Ok(valid),
        });
    let out = match (valid, format) {
        (Ok(valid), format) => {
            let mut out = valid_package(&valid, format);
            notice(&mut out, ctx, valid.package.schema_notice.as_deref(), 2);
            out
        }
        (Err(message), _) if verbose(ctx) && !message.starts_with(REFUSED) => return None,
        (Err(message), Format::Json) => {
            let mut out = print_json(&json!({ "ok": false, "error": message }));
            out.code = 1;
            out
        }
        // As `mapUserFacingError` words it.
        (Err(message), Format::Human)
            if message == format!("ENOENT: no such file or directory, open '{path}'") =>
        {
            fail(&format!("File not found: {path}"), &[])
        }
        (Err(message), Format::Human) => fail(&undriven_lines(&message), &[]),
    };
    ctx.answers(out.themed).then_some(out)
}

fn valid_package(valid: &ApPackageValidation, format: Format) -> Printed {
    let package = &valid.package;
    let (name, version, schema) = (&package.name, &package.version, &valid.schema);
    if matches!(format, Format::Json) {
        let mut out = json!({
            "ok": true,
            "name": name,
            "sourceName": package.source_name,
            "version": version,
            "schemaDefaulted": valid.schema_defaulted,
        });
        if let Some(from) = &valid.schema_upgraded_from {
            out["schemaUpgradedFrom"] = json!(from);
        }
        out["schema"] = json!(schema);
        return print_json(&out);
    }
    let mut out = Printed::styled();
    out.success(&undriven(&format!(
        "Valid Agent Plugins package {name}@{version}"
    )));
    if valid.schema_defaulted {
        out.info(&format!(
            "plugin.json had no $schema; accepted with default {schema}"
        ));
    }
    if let Some(from) = &valid.schema_upgraded_from {
        out.info(&format!(
            "plugin.json uses the legacy $schema {from}; read as {schema}"
        ));
    }
    out
}
