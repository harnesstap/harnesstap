//! `mcp` (`src/cli/commands/mcp.ts`): `search`, `list` and `show` when the MCP Registry answers
//! with JSON (`cloud_rs::get_json`) or the request is refused before any connection
//! (`cloud_rs::fetch_refused`, the action's `fail`), and `install`'s `apm.yml` check. An empty
//! query or identity, a `--limit` that is not a plain integer, every other outcome of the
//! request, a table on a terminal, output holding U+FFFD and registry text that could drive the
//! terminal or a shell ([`drives_terminal`], [`shell_safe`]) hand back.

use emit_rs::js::trim;
use serde_json::{Map, Value, json};

use super::pack::shell_quote;
use super::table::render_table;
use super::{
    ActionCall, Ctx, Format, Printed, fail, opt_str, output_format, print_json, uncolored,
};
use crate::mcp_registry::{names_proto, parse_list, parse_server, server_metadata};

/// `mcp search <query>`.
pub(super) fn search(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let query = trim(call.operands.first()?);
    if query.is_empty() {
        return None;
    }
    let url = cloud_rs::mcp_registry_servers_url(
        &base_url(ctx),
        Some(query),
        limit(call)?,
        opt_str(call, "cursor"),
    );
    request(call, ctx, &url, |payload, format| {
        server_list(payload, format, &["mcp", "search", query])
    })
}

/// `mcp list`.
pub(super) fn list(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let url = cloud_rs::mcp_registry_servers_url(
        &base_url(ctx),
        None,
        limit(call)?,
        opt_str(call, "cursor"),
    );
    request(call, ctx, &url, |payload, format| {
        server_list(payload, format, &["mcp", "list"])
    })
}

/// `mcp show <id>`.
pub(super) fn show(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let identity = trim(call.operands.first()?);
    if identity.is_empty() {
        return None;
    }
    let url = cloud_rs::mcp_registry_server_url(&base_url(ctx), identity);
    request(call, ctx, &url, |payload, format| {
        let Some(server) = parse_server(payload) else {
            return Some(fail(
                &format!("MCP registry returned an unusable server document for {identity}"),
                &[],
            ));
        };
        Some(match server_metadata(&server) {
            // The message holds the server's name.
            Err(message) if drives_terminal(&message) => return None,
            Err(message) => fail(&message, &[]),
            Ok(metadata) => match format {
                Err(invalid) => invalid,
                Ok(Format::Json) => print_json(&json!({ "server": server, "metadata": metadata })),
                Ok(Format::Human) => return server_details(&server, &metadata),
            },
        })
    })
}

/// Whether registry text holds a control character (C0, DEL, C1), a bidi control or mark, or a
/// Unicode line or paragraph separator, which the original prints raw. The registry is not
/// trusted: Rust never prints those in human output.
pub(crate) fn drives_terminal(text: &str) -> bool {
    text.chars().any(drives)
}

fn drives(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}')
        || matches!(c, '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// `text` with each character [`drives_terminal`] looks for written as `\u{..}`, for text the
/// library holds.
pub(crate) fn undriven(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if drives(c) {
            out.extend(c.escape_unicode());
        } else {
            out.push(c);
        }
    }
    out
}

/// `text` with each character [`drives_terminal`] finds written as `\u{..}`: what an untrusted
/// file says can then be shown.
pub(super) fn visible(text: &str) -> String {
    text.chars().fold(String::new(), |mut out, c| {
        match drives_terminal(c.encode_utf8(&mut [0; 4])) {
            true => out.extend(c.escape_unicode()),
            false => out.push(c),
        }
        out
    })
}

/// [`undriven`] line by line, for a message that has line breaks of its own.
pub(crate) fn undriven_lines(text: &str) -> String {
    let lines: Vec<String> = text.split('\n').map(undriven).collect();
    lines.join("\n")
}

/// Whether registry text can go in a command to paste, in any shell: only characters that need
/// no quotes. What `shellQuote` quotes is not safe everywhere (`$`, a backtick and `!` in a POSIX
/// shell, `%` in cmd, `\"` and smart quotes in PowerShell).
pub(super) fn shell_safe(text: &str) -> bool {
    text.bytes()
        .all(|b| b.is_ascii_alphanumeric() || b"_./:@+=,-".contains(&b))
}

/// The `ui.kvBlock` of `mcp show`.
fn server_details(server: &Map<String, Value>, metadata: &Map<String, Value>) -> Option<Printed> {
    let mut out = Printed::styled();
    let mut safe = true;
    let mut kv = |key: &str, value: Option<&Value>| {
        if let Some(value) = value.and_then(Value::as_str) {
            safe &= !drives_terminal(value);
            out.kv(key, value);
        }
    };
    kv("Name", server.get("name"));
    kv("Version", server.get("version").or(Some(&json!("latest"))));
    kv("Title", server.get("title"));
    kv("Description", server.get("description"));
    kv("Transport", metadata.get("transport"));
    kv("Command", metadata.get("command"));
    let args = metadata.get("args").and_then(Value::as_array).map(|args| {
        let args: Vec<&str> = args.iter().filter_map(Value::as_str).collect();
        Value::String(args.join(" "))
    });
    kv("Args", args.as_ref());
    kv("URL", metadata.get("url"));
    safe.then_some(out)
}

/// `printServerList`: `next` is the command whose `--cursor` gives the next page.
fn server_list(payload: &Value, format: Result<Format, Printed>, next: &[&str]) -> Option<Printed> {
    let result = match parse_list(payload)? {
        Ok(result) => result,
        Err(message) => return Some(fail(message, &[])),
    };
    match format {
        Err(invalid) => return Some(invalid),
        Ok(Format::Json) => return Some(print_json(&Value::Object(result))),
        Ok(Format::Human) => {}
    }
    let servers = result["servers"].as_array()?;
    let rows: Vec<[String; 3]> = servers
        .iter()
        .map(|hit| {
            ["name", "version", "description"]
                .map(|key| hit["server"][key].as_str().unwrap_or_default().to_owned())
        })
        .collect();
    if rows.iter().flatten().any(|cell| drives_terminal(cell)) {
        return None;
    }
    let mut out = Printed::styled();
    out.stdout.push_str(&render_table(
        [("NAME", 40), ("VERSION", 10), ("DESCRIPTION", 48)],
        &rows,
        None,
        "No MCP registry servers matched.",
    ));
    if let Some(cursor) = result.get("nextCursor").and_then(Value::as_str) {
        if !shell_safe(cursor) {
            return None;
        }
        let args = [next, &["--cursor", cursor]].concat();
        let args: Vec<String> = args.into_iter().map(shell_quote).collect();
        out.info(&format!("Next page: ht {}", args.join(" ")));
    }
    Some(out)
}

/// `mcp install <id>`: `handleInstallCommand([], { ...opts, mcp: id })`.
pub(super) fn install(call: &ActionCall, ctx: &Ctx) -> Option<Printed> {
    let identity = trim(call.operands.first()?);
    if identity.is_empty() {
        return None;
    }
    let mut opts = call.opts.clone();
    opts.last_mut()?
        .insert("mcp".into(), Value::String(identity.into()));
    let install = ActionCall {
        path: call.path.clone(),
        args: call.args.clone(),
        opts,
        operands: Vec::new(),
    };
    super::apply::install(&install, ctx)
}

fn base_url(ctx: &Ctx) -> String {
    cloud_rs::mcp_registry_base_url(ctx.host.var("HARNESSTAP_MCP_REGISTRY_URL").as_deref())
}

/// `String(opts.limit ? Number(opts.limit) : 20)` for a plain integer, `None` for the rest.
fn limit(call: &ActionCall) -> Option<&str> {
    match opt_str(call, "limit") {
        None | Some("") => Some("20"),
        Some(s)
            if s == "0"
                || (s.len() <= 15
                    && !s.starts_with('0')
                    && s.bytes().all(|b| b.is_ascii_digit())) =>
        {
            Some(s)
        }
        Some(_) => None,
    }
}

/// `registryGet(url)`, then `answer` with the payload and `--format` (parsed after the request).
/// `printRegistryError` when the request is refused before any connection. What the
/// run prints is checked before the request goes out, so a run handed back for it sends nothing.
fn request(
    call: &ActionCall,
    ctx: &Ctx,
    url: &str,
    answer: impl FnOnce(&Value, Result<Format, Printed>) -> Option<Printed>,
) -> Option<Printed> {
    // fetch_refused waits out the retry delays: only for an output that is printed.
    if !ctx.answers(false) {
        return None;
    }
    if let Some(message) = cloud_rs::fetch_refused(url) {
        return Some(fail(&message, &[]));
    }
    let format = output_format(call);
    if matches!(format, Ok(Format::Human)) && !ctx.answers(uncolored()) {
        return None;
    }
    let headers = [("Accept", "application/json"), ("User-Agent", "harnesstap")];
    let payload = cloud_rs::get_json(url, &headers, &|name| ctx.host.var(name))?;
    if names_proto(&payload) {
        return None;
    }
    let out = answer(&payload, format)?;
    let replaced = |text: &str| text.contains('\u{fffd}');
    (!replaced(&out.stdout) && !replaced(&out.stderr)).then_some(out)
}

#[cfg(test)]
mod tests {
    use super::shell_safe;

    #[test]
    fn only_unquoted_ascii_is_shell_safe() {
        assert!(shell_safe("io.example/Alpha:1.0.0"));
        assert!(shell_safe("azAZ09_./:@+=,-"));
        for c in " \"'$`!\\%^&|;<>()*?~#{}[]\n\u{1b}\u{201c}\u{201d}\u{2019}\u{e9}\u{202e}".chars()
        {
            assert!(!shell_safe(&format!("a{c}b")), "{c:?}");
        }
    }
}
