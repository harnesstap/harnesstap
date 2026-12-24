//! `doctor` (`src/cli/commands/doctor.ts`). Two fields describe this binary instead of Node
//! (ADR-030): `node` is null and `native_module` is the bundled SQLite.

use db_rs::paths::{db_path, harnesstap_dir};
use harness_rs::scanner::detect_platforms;
use models_rs::harness::get_harness_preference;
use plugin_model_rs::claude_pins::resolve_home_root;
use serde_json::json;

use super::harness::{ctx as model_ctx, open};
use super::{Ctx, Format, Noted, Printed, fail, output_format, print_json, uncolored};
use crate::commander::ActionCall;

const ENGINE: &str = "rusqlite";

pub(super) fn doctor(call: &ActionCall, cli: &Ctx) -> Option<Printed> {
    let format = match output_format(call) {
        Ok(format) => format,
        Err(printed) => return Some(printed),
    };
    if !cli.answers(matches!(format, Format::Human) && uncolored()) {
        return None;
    }
    let db = open(cli.host)?;
    let env = |name: &str| cli.host.var(name);
    let registered = get_harness_preference(&model_ctx(&db, &env))
        .noted()?
        .map(|p| p.registered_harnesses)
        .unwrap_or_default();
    let home = resolve_home_root(&env);
    let detected = detect_platforms(&home);
    Some(report(
        &format,
        db_rs::connection::check_sqlite(),
        [&home, &harnesstap_dir(&env), &db_path(&env)],
        &registered,
        &detected,
    ))
}

fn report(
    format: &Format,
    sqlite: Result<(), String>,
    [home, harnesstap, database]: [&str; 3],
    registered: &[String],
    detected: &[&str],
) -> Printed {
    let mut out = if let Format::Json = format {
        let native = match &sqlite {
            Ok(()) => json!({ "ok": true, "engine": ENGINE }),
            Err(detail) => json!({ "ok": false, "engine": ENGINE, "detail": detail }),
        };
        print_json(&json!({
            "node": null,
            "native_module": native,
            "paths": { "home": home, "harnesstap": harnesstap, "database": database },
            "harnesses": { "registered": registered, "detected": detected },
        }))
    } else {
        let native = match &sqlite {
            Ok(()) => ENGINE.to_owned(),
            Err(detail) => format!("{ENGINE} ({detail})"),
        };
        let or_none = |list: String| {
            if list.is_empty() {
                "(none)".to_owned()
            } else {
                list
            }
        };
        let mut out = Printed::styled();
        out.kv("Node", "(not used)");
        out.kv("Native module", &native);
        out.kv("HOME", home);
        out.kv("HarnessTap dir", harnesstap);
        out.kv("Database", database);
        out.kv("Registered harnesses", &or_none(registered.join(", ")));
        out.kv("Detected on disk", &or_none(detected.join(", ")));
        if let Err(detail) = &sqlite {
            out.stderr = fail(&format!("Native module check failed: {detail}."), &[]).stderr;
        }
        out
    };
    if sqlite.is_err() {
        out.code = 1;
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_failed_sqlite_check_exits_1_with_its_reason() {
        let run = |format| {
            let paths = ["/h", "/h/.harnesstap", "/h/.harnesstap/harnesstap.db"];
            report(&format, Err("no memory".to_owned()), paths, &[], &[])
        };
        let json = run(Format::Json);
        let payload: serde_json::Value = serde_json::from_str(&json.stdout).unwrap();
        assert_eq!(
            payload["native_module"],
            json!({ "ok": false, "engine": "rusqlite", "detail": "no memory" })
        );
        assert_eq!((json.code, json.stderr.is_empty()), (1, true));
        let human = run(Format::Human);
        assert!(human.stdout.contains("rusqlite (no memory)"));
        assert_eq!(
            (human.code, &*human.stderr),
            (1, "Error: Native module check failed: no memory.\n")
        );
    }
}
