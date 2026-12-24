//! The CLI front end of `ht`: what `src/bin.ts` and `runHarnesstapCli` (`src/cli/runtime.ts`)
//! do before an action runs, with commander 13's parse over the original's command tree
//! (`data/tree.json`, dumped by `tests/dump-tree.ts`). It answers root help, the
//! `uninstall` and `version` guards, `--help` on any command, a command group's own help
//! and every commander error, colored or not, plus the actions ported in `actions/`; for
//! anything else (themed action output in color, errors under `--verbose`) it says so and the
//! original runs.

pub mod actions;
pub mod apply_resolve;
pub mod apply_summary;
pub mod catalog_config;
pub mod commander;
pub mod host_plugin_view_policy;
mod mcp_registry;
pub mod plugin_apply_source;
pub mod tree;

use commander::Stop;
use tree::{Node, tree};
use ui_rs::Theme;
use ui_rs::color::node_color_depth;
use ui_rs::theme::strip_color;

/// `text` from a server or the library, each of its lines with the characters that drive a terminal
/// escaped: safe to store and print later.
pub fn safe_text(text: &str) -> String {
    actions::mcp::undriven_lines(text)
}

/// `GLOBAL_DEFAULT_PROFILE_NAME` and `LEGACY_DEFAULT_PROFILE_NAME` (`src/constants/profile.ts`).
const GLOBAL_DEFAULT_PROFILE_NAME: &str = "global default";
const LEGACY_DEFAULT_PROFILE_NAME: &str = "default";

/// What the profile shorthand (`rewriteProfileShorthandArgv`) finds in the database.
pub enum ProfileNames {
    Names(Vec<String>),
    /// Opening the database or reading the profiles threw: the original keeps argv.
    Failed,
    /// The host cannot tell: the original has to run.
    Unknown,
}

pub trait Host {
    fn var(&self, name: &str) -> Option<String>;
    fn stdout_is_tty(&self) -> bool;
    fn stderr_is_tty(&self) -> bool;
    /// `process.stdout.columns` on a TTY. `None` when it is not known: an action's output, which
    /// may fit the terminal, then goes to the original.
    fn stdout_columns(&self) -> Option<u32> {
        None
    }
    /// `process.stdin.isTTY`. Defaults to a TTY, where actions that would prompt hand back.
    fn stdin_is_tty(&self) -> bool {
        true
    }
    /// Whether a question can be put to the person at this terminal. Off by default: a host that
    /// only looks like a terminal has nobody to answer.
    fn prompts(&self) -> bool {
        false
    }
    /// `process.cwd()`; `None` sends actions that resolve paths to the original.
    fn cwd(&self) -> Option<String> {
        None
    }
    /// `process.ppid`; `None` sends actions that need it to the original.
    fn parent_id(&self) -> Option<u32> {
        None
    }
    /// Opens the database (creating and migrating it like `getDb` + `initializeSchema`) and
    /// lists the profile plugin names (`listProfilePluginsCommand`).
    fn profile_names(&mut self) -> ProfileNames;
    /// Prints `text` to stdout while the action still runs, which a sign-in needs: every other
    /// output waits for the action's end.
    fn show_now(&self, _text: &str) {}
    /// Asks `question` on the terminal and gives the line typed. `None`: nobody can answer.
    fn ask(&self, _question: &str) -> Option<String> {
        None
    }
    /// Waits before the next question to a server.
    fn pause(&self, time: std::time::Duration) {
        std::thread::sleep(time);
    }
    /// `setTelemetryProduct("cli")`, `maybeWarnCliTelemetry` and `trackCliStartup`, run just
    /// before an answer that comes after them in the original.
    fn telemetry_prologue(&mut self, args: &[String]);
}

#[derive(Debug, PartialEq)]
pub enum Outcome {
    /// Run the original with the same argv.
    Original,
    Answer {
        stdout: String,
        stderr: String,
        code: u8,
    },
    /// An action ran: print this, then do what `runHarnesstapCli` does after a parse that
    /// returned (`maybeNotifyCliUpdate` with this exit code).
    Acted {
        stdout: String,
        stderr: String,
        code: u8,
        /// The writes in order, as (to stderr, bytes): a terminal shows both streams.
        order: Vec<(bool, usize)>,
    },
}

fn answer_out(stdout: String) -> Outcome {
    Outcome::Answer {
        stdout,
        stderr: String::new(),
        code: 0,
    }
}

/// JavaScript's `\s` and `String.prototype.trim` set.
fn is_js_space(c: char) -> bool {
    matches!(
        c,
        '\t' | '\n' | '\u{b}' | '\u{c}' | '\r' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// `ensureErrorPrefix` (`src/copy/cli.ts`).
pub fn ensure_error_prefix(message: &str) -> String {
    let mut rest = message;
    if rest
        .get(..6)
        .is_some_and(|p| p.eq_ignore_ascii_case("error:"))
    {
        rest = rest[6..].trim_start_matches(is_js_space);
    }
    let stripped = rest.trim_matches(is_js_space);
    if stripped.is_empty() {
        return "Error: Something went wrong.".to_string();
    }
    if stripped.ends_with(['.', '!', '?']) {
        format!("Error: {stripped}")
    } else {
        format!("Error: {stripped}.")
    }
}

/// `fail(message, { hint })` (`src/cli/shared.ts`) with exit code 1.
fn fail(message: &str, hint: &str) -> Outcome {
    let error = ensure_error_prefix(message);
    let mut stderr = format!("{error}\n");
    if !hint.trim_matches(is_js_space).is_empty() && ensure_error_prefix(hint) != error {
        stderr.push_str(hint);
        stderr.push('\n');
    }
    Outcome::Answer {
        stdout: String::new(),
        stderr,
        code: 1,
    }
}

const ROOT_VERSION_FLAGS: &[&str] = &["-V", "--version", "--harnesstap-version"];
/// The actions that read verbose themselves and hand back the errors it prints a stack for.
/// `__complete` has no error to print.
const VERBOSE_ACTIONS: [&[&str]; 4] = [
    &["__complete"],
    &["pack"],
    &["plugin", "validate"],
    &["plugin", "validate-package"],
];

const ROOT_PASSTHROUGH_FLAGS: &[&str] = &["-v", "--verbose", "--no-color", "--no-interactive"];

/// `isRootVersionRequest` (`src/cli/root-flags.ts`).
pub fn is_root_version_request(args: &[String]) -> bool {
    let mut saw = false;
    for arg in args {
        if arg == "--" {
            return false;
        }
        if ROOT_VERSION_FLAGS.contains(&arg.as_str()) {
            saw = true;
        } else if !arg.starts_with('-') {
            return false;
        }
    }
    saw
}

/// `isRootHelpRequest` (`src/cli/root-flags.ts`).
pub fn is_root_help_request(args: &[String]) -> bool {
    if args.is_empty() {
        return true;
    }
    let mut saw = false;
    for arg in args {
        if arg == "--" {
            return false;
        }
        if arg == "-h" || arg == "--help" {
            saw = true;
        } else if !ROOT_PASSTHROUGH_FLAGS.contains(&arg.as_str()) && !arg.starts_with('-') {
            return false;
        }
    }
    saw
}

/// `positionalArgvTokens` (`src/cli/root-flags.ts`).
fn positional_tokens(args: &[String]) -> Vec<&str> {
    let mut tokens = Vec::new();
    for (i, arg) in args.iter().enumerate() {
        if arg.is_empty() {
            continue;
        }
        if arg == "--" {
            tokens.extend(args[i + 1..].iter().map(String::as_str));
            break;
        }
        if !arg.starts_with('-') {
            tokens.push(arg.as_str());
        }
    }
    tokens
}

/// `firstPositionalIndex` (`src/cli/runtime.ts`), over argv without node and the script.
fn first_positional_index(args: &[String]) -> Option<usize> {
    for (i, token) in args.iter().enumerate() {
        if token == "--" {
            return (i + 1 < args.len()).then_some(i + 1);
        }
        if token.is_empty() || !token.starts_with('-') {
            return Some(i);
        }
    }
    None
}

fn env_truthy(host: &dyn Host, name: &str) -> bool {
    host.var(name).is_some_and(|v| !v.is_empty())
}

/// Themed action output is surely plain: `theme` styles only when `NO_COLOR` is unset and
/// chalk's `supports-color` level is above 0. `false` when it could be colored.
fn themed_output_is_plain(host: &dyn Host, args: &[String]) -> bool {
    if env_truthy(host, "NO_COLOR") || args.iter().any(|a| a == "--no-color") {
        return true;
    }
    let forced = host.var("FORCE_COLOR");
    if matches!(forced.as_deref(), Some("0" | "false")) {
        return true;
    }
    let color_flag = args
        .iter()
        .any(|a| a == "--color" || a == "--colors" || a.starts_with("--color="));
    forced.is_none()
        && !color_flag
        && (!host.stdout_is_tty() || host.var("TERM").as_deref() == Some("dumb"))
}

/// The theme an action's `ui` lines are styled with: chalk's stdout level, `NO_COLOR` and the
/// terminal's width, and `disableColor()` from the `preAction` hook when commander parsed
/// `--no-color`. `None` when that colors on Windows (chalk reads `os.release()`), on a terminal
/// of unknown width, or when it is plain but `themed_output_is_plain` cannot tell (not recorded).
fn action_theme(host: &dyn Host, args: &[String], call: &commander::ActionCall) -> Option<Theme> {
    let release = cfg!(windows).then_some("0");
    let tty = host.stdout_is_tty();
    let mut theme = Theme::detect(&|n| host.var(n), args, tty, release);
    if tty {
        theme.columns = Some(host.stdout_columns()?);
    }
    if call.opts_with_globals().get("color") == Some(&serde_json::Value::Bool(false)) {
        theme.disable_color();
    }
    let answered = if theme.color_enabled() {
        !cfg!(windows)
    } else {
        themed_output_is_plain(host, args)
    };
    answered.then_some(theme)
}

/// The theme `printRootHelp`, commander's `formatHelp` and `printHelpCommand` style with:
/// chalk's stdout level, `NO_COLOR`, and `disableColor()` when `--no-color` is anywhere in argv. `None` on Windows
/// when it would color: chalk reads `os.release()` there, which the host does not give.
pub(crate) fn help_theme(host: &dyn Host, args: &[String]) -> Option<Theme> {
    // Any release stands in on Windows: past the TTY check it reads as colored, handed back.
    let release = cfg!(windows).then_some("0");
    let mut theme = Theme::detect(&|n| host.var(n), args, host.stdout_is_tty(), release);
    if args.iter().any(|a| a == "--no-color") {
        theme.disable_color();
    }
    (!cfg!(windows) || !theme.color_enabled()).then_some(theme)
}

/// commander's `getOutHasColors`/`getErrHasColors`: `useColor()`, else the stream is a TTY
/// and `hasColors()` (Node's color depth of 4 bits or more).
fn commander_has_colors(host: &dyn Host, tty: bool) -> bool {
    if env_truthy(host, "NO_COLOR")
        || matches!(host.var("FORCE_COLOR").as_deref(), Some("0" | "false"))
    {
        return false;
    }
    if env_truthy(host, "FORCE_COLOR") || host.var("CLICOLOR_FORCE").is_some() {
        return true;
    }
    tty && node_color_depth(&|n| host.var(n), None) >= 4
}

/// The help of the command at `path` as `helpInformation` writes it: the dumped level 3 text
/// at the theme's level, stripped when commander finds no colors on the stream. The root's is
/// `renderRootHelpText` for this run.
fn commander_help(
    theme: &Theme,
    root: &Node,
    path: &[String],
    has_colors: bool,
    name: &str,
    version: &str,
) -> Option<String> {
    let help = if path.is_empty() {
        &tree().root_help
    } else {
        &node_at(root, path)?.help
    };
    let text = if has_colors {
        theme.recolor(help)
    } else {
        strip_color(help)
    };
    Some(if path.is_empty() {
        fill_root_help(&text, name, version)
    } else {
        text
    })
}

/// Node warns on stderr, with its pid, that `NO_COLOR` is ignored once the original reads a
/// color depth (`getColorDepth`) with `FORCE_COLOR` forcing colors: such runs go to the original.
fn node_warns_about_color(host: &dyn Host) -> bool {
    (host.var("NO_COLOR").is_some() || host.var("NODE_DISABLE_COLORS").is_some())
        && matches!(
            host.var("FORCE_COLOR").as_deref(),
            Some("" | "1" | "2" | "3" | "true")
        )
}

/// `resolveInvocationName`: `ht` when launched as `ht`, else `harnesstap`.
pub fn invocation_name(program: &str) -> &'static str {
    let base = program.rsplit(['/', '\\']).next().unwrap_or(program);
    if base == "ht" { "ht" } else { "harnesstap" }
}

/// `{name}` is on the title and usage lines of the root help, `{version}` on the title.
fn fill_root_help(text: &str, name: &str, version: &str) -> String {
    text.replacen("{name}", name, 2)
        .replacen("{version}", version, 1)
}

fn node_at<'a>(root: &'a Node, path: &[String]) -> Option<&'a Node> {
    let mut node = root;
    for name in path {
        node = node.commands.iter().find(|c| &c.name == name)?;
    }
    Some(node)
}

/// `findContextCommand` + `commandPath` (`src/cli/runtime.ts`), over the argv the user typed.
fn context_command_path(root: &Node, args: &[String]) -> String {
    let mut node = root;
    let mut names = Vec::new();
    for arg in args {
        if arg.starts_with('-') {
            continue;
        }
        match node.find_command(arg) {
            Some(sub) => {
                names.push(sub.name.as_str());
                node = sub;
            }
            None => break,
        }
    }
    names.join(" ")
}

/// `isGroupedCommandFallbackError` and the rewrite to an unknown command in `runHarnesstapCli`.
fn grouped_fallback(message: &str, args: &[String]) -> Option<String> {
    const GROUPS: &[&str] = &[
        "plugin",
        "resource",
        "auth",
        "migrate",
        "harness",
        "environment",
        "profile",
    ];
    let lower = message.to_lowercase();
    let start = lower.find("too many arguments for '")? + "too many arguments for '".len();
    let name_len = message[start..].find('\'')?;
    let name = &message[start..start + name_len];
    if !GROUPS.iter().any(|g| g.eq_ignore_ascii_case(name)) {
        return None;
    }
    // The second regex wants `'. Expected 0 arguments but got <n>.`; without it the name is "command".
    let tail = &message[start + name_len..];
    let zero = tail
        .strip_prefix("'. Expected 0 arguments but got ")
        .and_then(|t| t.strip_suffix('.'))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()));
    let name = if zero { name } else { "command" };
    let attempted = args
        .iter()
        .position(|a| a == name)
        .and_then(|i| args.get(i + 1))
        .filter(|a| !a.is_empty());
    Some(match attempted {
        Some(sub) => format!("error: unknown command '{name} {sub}'"),
        None => format!("error: unknown command '{name}'"),
    })
}

thread_local! {
    static PACKAGE_VERSION: std::cell::RefCell<String> = const { std::cell::RefCell::new(String::new()) };
}

/// The baked `PACKAGE_VERSION` of the current [`run`] (`writeLockfile` stamps it).
pub(crate) fn package_version() -> String {
    PACKAGE_VERSION.with(|v| v.borrow().clone())
}

/// Sets [`package_version`] for a caller of the actions that does not go through [`run`].
pub fn set_package_version(version: &str) {
    PACKAGE_VERSION.with(|v| *v.borrow_mut() = version.to_owned());
}

/// Runs the front end over `args` (argv without the program). `program` is argv\[0\],
/// `version` the baked `PACKAGE_VERSION`.
pub fn run(host: &mut dyn Host, program: &str, args: &[String], version: &str) -> Outcome {
    match run_or_hand_back(host, program, args, version) {
        Outcome::Original if completes_for_bash(args) => answer_out(String::new()),
        outcome => outcome,
    }
}

/// Whether these are the arguments of `__complete` for a shell other than zsh and fish. It is
/// never handed back: it gets no candidate instead (ADR-025).
pub fn completes_for_bash(args: &[String]) -> bool {
    let Some(at) = first_positional_index(args).filter(|&i| args[i] == "__complete") else {
        return false;
    };
    let shell = args[at + 1..].iter().find(|a| !a.starts_with('-'));
    !shell.is_some_and(|s| s == "zsh" || s == "fish")
}

fn run_or_hand_back(host: &mut dyn Host, program: &str, args: &[String], version: &str) -> Outcome {
    set_package_version(version);
    // src/bin.ts
    if is_root_version_request(args) || node_warns_about_color(host) {
        return Outcome::Original;
    }
    if is_root_help_request(args) {
        let Some(theme) = help_theme(host, args) else {
            return Outcome::Original;
        };
        let text = theme.recolor(&tree().root_help);
        return answer_out(fill_root_help(&text, invocation_name(program), version));
    }

    // runHarnesstapCli
    let positional = args.iter().find(|t| *t != "--" && !t.starts_with('-'));
    match positional.map(String::as_str) {
        Some("uninstall") => {
            return fail(
                "HarnessTap has no uninstall command.",
                "Remove the CLI with: npm uninstall -g harnesstap",
            );
        }
        Some("version") => {
            return fail(
                "HarnessTap has no version command.",
                "Print the version with: ht --version",
            );
        }
        _ => {}
    }
    // Everything below comes after `maybeWarnCliTelemetry` and `trackCliStartup` in the
    // original: decide first, then run that prologue only when Rust answers.
    let outcome = after_prologue(host, args, invocation_name(program), version);
    if outcome != Outcome::Original {
        host.telemetry_prologue(args);
    }
    outcome
}

/// `runHarnesstapCli` from the profile shorthand on: the parse and the action.
fn after_prologue(host: &mut dyn Host, args: &[String], name: &str, version: &str) -> Outcome {
    // A settings file only `JSON.parse` reads: every reader here would take the defaults.
    if settings_rs::settings_held(&db_rs::paths::harnesstap_dir(&|n: &str| host.var(n))) {
        return Outcome::Original;
    }
    let data = tree();
    // rewriteProfileShorthandArgv
    if let Some(index) = first_positional_index(args) {
        let candidate = &args[index];
        if !candidate.is_empty() && !data.top_level_tokens.iter().any(|t| t == candidate) {
            match host.profile_names() {
                ProfileNames::Unknown => return Outcome::Original,
                ProfileNames::Failed => {}
                ProfileNames::Names(names) => {
                    let has = |n: &str| names.iter().any(|x| x == n);
                    let legacy = candidate == LEGACY_DEFAULT_PROFILE_NAME
                        && has(GLOBAL_DEFAULT_PROFILE_NAME);
                    if has(candidate) || legacy {
                        // `profile use <candidate>`: an action.
                        return Outcome::Original;
                    }
                }
            }
        }
    }

    // ensureCommandsForArgv
    let positionals = positional_tokens(args);
    let first = positionals.first().copied();
    let root = data.root_with(first.and_then(|f| data.catalog_loader(f)));
    settle(
        host,
        &root,
        commander::parse(&root, args),
        args,
        name,
        version,
    )
}

/// `registerDeprecatedLayerAlias`: the warning, then the program parses `plugin` followed by
/// what comes after `layer` in argv, which the errors and the theme still read as typed.
fn layer_alias(
    host: &mut dyn Host,
    root: &Node,
    theme: Option<Theme>,
    args: &[String],
    name: &str,
    version: &str,
) -> Outcome {
    let Some(theme) = theme else {
        return Outcome::Original;
    };
    let Some(at) = args.iter().position(|a| a == "layer") else {
        return Outcome::Original;
    };
    // Whether a root option typed before the alias outlives the second parse is not recorded.
    if at > 0 {
        return Outcome::Original;
    }
    let mut rest = vec!["plugin".to_string()];
    rest.extend_from_slice(&args[at + 1..]);
    let warning = ui_rs::render_warn(
        &theme,
        "ht layer is now ht plugin. The old spelling works for one release.",
        None,
    );
    let mut outcome = settle(
        host,
        root,
        commander::parse(root, &rest),
        args,
        name,
        version,
    );
    match &mut outcome {
        Outcome::Original => {}
        Outcome::Answer { stdout, .. } => stdout.insert_str(0, &format!("{warning}\n")),
        Outcome::Acted { stdout, order, .. } => {
            stdout.insert_str(0, &format!("{warning}\n"));
            order.insert(0, (false, warning.len() + 1));
        }
    }
    outcome
}

/// What a parse stopped on, answered. `args` is argv as typed.
fn settle(
    host: &mut dyn Host,
    root: &Node,
    stop: Stop,
    args: &[String],
    name: &str,
    version: &str,
) -> Outcome {
    match stop {
        Stop::Unsupported | Stop::Completed => Outcome::Original,
        Stop::Action {
            call,
            group_help: false,
        } => {
            let reads_verbose = VERBOSE_ACTIONS.iter().any(|path| call.path == *path);
            if !reads_verbose && args.iter().any(|a| a == "-v" || a == "--verbose") {
                return Outcome::Original;
            }
            // Whether output is printed by the Rust answer: themed output only when it
            // would be plain. The update notice now runs after a Rust action
            // (`Outcome::Acted`), so the exit code no longer decides it.
            let theme = action_theme(host, args, &call);
            if call.path == ["layer"] {
                return layer_alias(host, root, theme, args, name, version);
            }
            actions::set_theme(theme);
            let plain = theme.is_some_and(|t| !t.color_enabled());
            let shown = move |_code: u8, themed: bool| !themed || plain;
            let Some(printed) = actions::run(&call, host, args, &shown) else {
                return Outcome::Original;
            };
            if !shown(printed.code, printed.themed) {
                return Outcome::Original;
            }
            let code = printed.code;
            let (order, stdout, stderr) = printed.into_parts();
            Outcome::Acted {
                stdout,
                stderr,
                code,
                order,
            }
        }
        Stop::Action {
            call,
            group_help: true,
        } => {
            let has_colors = commander_has_colors(host, host.stdout_is_tty());
            let Some(stdout) = help_theme(host, args).and_then(|theme| {
                commander_help(&theme, root, &call.path, has_colors, name, version)
            }) else {
                return Outcome::Original;
            };
            Outcome::Acted {
                order: vec![(false, stdout.len())],
                stdout,
                stderr: String::new(),
                code: 0,
            }
        }
        Stop::Help { path, to_stderr } => {
            let tty = if to_stderr {
                host.stderr_is_tty()
            } else {
                host.stdout_is_tty()
            };
            let has_colors = commander_has_colors(host, tty);
            let Some(help) = help_theme(host, args)
                .and_then(|theme| commander_help(&theme, root, &path, has_colors, name, version))
            else {
                return Outcome::Original;
            };
            if to_stderr {
                Outcome::Answer {
                    stdout: String::new(),
                    stderr: help,
                    code: 0,
                }
            } else {
                answer_out(help)
            }
        }
        Stop::Error { message, code } => {
            if args.iter().any(|a| a == "-v" || a == "--verbose") {
                // renderCliError prints the CommanderError stack.
                return Outcome::Original;
            }
            let message = if code == "commander.excessArguments" {
                grouped_fallback(&message, args).unwrap_or(message)
            } else {
                message
            };
            let path = context_command_path(root, args);
            let hint = if path.is_empty() {
                "Run ht --help to see the options.".to_string()
            } else {
                format!("Run ht {path} --help to see the options.")
            };
            fail(&message, &hint)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_prefix_matches_copy() {
        assert_eq!(
            ensure_error_prefix("error: unknown option '--x'"),
            "Error: unknown option '--x'."
        );
        assert_eq!(ensure_error_prefix("ERROR:   done!"), "Error: done!");
        assert_eq!(
            ensure_error_prefix("error:  "),
            "Error: Something went wrong."
        );
        assert_eq!(
            ensure_error_prefix("a\n(Did you mean b?)"),
            "Error: a\n(Did you mean b?)."
        );
    }

    #[test]
    fn grouped_fallback_names_the_attempted_subcommand() {
        let args: Vec<String> = ["resource", "日本語"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(
            grouped_fallback(
                "error: too many arguments for 'resource'. Expected 0 arguments but got 1.",
                &args
            ),
            Some("error: unknown command 'resource 日本語'".to_string())
        );
        assert_eq!(
            grouped_fallback(
                "error: too many arguments for 'lock'. Expected 0 arguments but got 1.",
                &args
            ),
            None
        );
    }
}
