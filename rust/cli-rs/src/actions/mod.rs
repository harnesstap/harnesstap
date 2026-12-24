//! Actions answered without the original, one module per command group. Each builds its
//! whole output in memory; `lib.rs` prints it unless it is themed and colors are on. `ui`
//! lines are styled with the run's theme ([`set_theme`]); an output made only of them is
//! [`Printed::styled`], printed in color too. An
//! action that writes files or the database decides its outcome first and writes only when
//! [`Ctx::answers`] says that outcome is printed, so the original never runs after a partial
//! write.

use std::cell::Cell;

use serde_json::Value;
use serializers_rs::plugin_source::take_refusal;
use ui_rs::{Theme, Token, render_danger, render_hint, render_kv, render_success, render_warn};

use crate::Host;
use crate::commander::ActionCall;

/// What a service gave; its error ends the command with that message.
macro_rules! given {
    ($result:expr) => {
        match $result {
            Ok(value) => value,
            Err(error) => {
                let message = $crate::actions::mcp::undriven_lines(&error.to_string());
                return Some($crate::actions::thrown(&message));
            }
        }
    };
}

thread_local! {
    /// The last error that kept this run from an answer of its own.
    static UNANSWERED: std::cell::RefCell<Option<String>> =
        const { std::cell::RefCell::new(None) };
}

/// Notes why there is no value, for a run that then ends without an answer.
pub(crate) trait Noted<T> {
    fn noted(self) -> Option<T>;
}

impl<T, E: std::fmt::Display> Noted<T> for Result<T, E> {
    fn noted(self) -> Option<T> {
        self.map_err(|e| UNANSWERED.set(Some(e.to_string()))).ok()
    }
}

/// Notes that a run stops for values nobody gave, for a run that then ends without an answer.
fn note_missing_values() {
    UNANSWERED.set(Some(
        "This command needs more values. Pass them as arguments (see --help), or run it in a terminal to be asked"
            .to_owned(),
    ));
}

/// What a run without an answer of its own ends with: the error it met, if it noted one.
pub(crate) fn unanswered() -> Printed {
    let message = UNANSWERED.take();
    let message = message.filter(|m| !emit_rs::js::trim(m).is_empty());
    thrown(&match message {
        Some(message) => {
            let message = match message.strip_prefix(serializers_rs::HELD_PREFIX) {
                Some(reason) => format!("This cannot be done: {reason}"),
                None => message,
            };
            mcp::undriven_lines(&message)
        }
        None => "This command could not be completed".to_owned(),
    })
}

pub mod add;
mod add_install;
mod apply;
pub mod apply_local;
mod ask;
mod audit;
mod auth;
mod completion;
mod config;
mod create;
mod device_prompt;
mod directories;
mod doctor;
mod environment;
mod environment_write;
mod github;
mod harness;
mod help;
mod history;
mod init;
mod lock;
mod marketplace;
mod marketplace_edit;
pub(crate) mod mcp;
mod migrate;
mod mirror;
mod notifications;
mod open;
mod pack;
mod pins;
mod plugin;
mod plugin_add;
pub mod plugin_catalog;
mod plugin_check;
mod plugin_edit;
mod plugin_editor;
mod plugin_from_source;
pub mod plugin_origin;
mod plugin_origin_git;
mod plugin_package;
pub mod plugin_publish;
pub mod plugin_pull;
mod plugin_validate;
mod plugin_write;
mod profile;
mod profile_copy;
mod profile_create;
mod profile_live;
mod profile_preview;
mod profile_stash;
mod prompt;
pub mod remote;
mod remote_list;
pub(crate) mod resource;
mod resource_show;
mod scan;
mod sidecar;
mod skill_source;
mod status;
mod table;
mod targets;
mod trust;

pub(crate) use config::faithful as faithful_manifest_error;
pub(crate) use targets::preference_harnesses;

/// What an action knows about the run besides its own options.
pub struct Ctx<'a> {
    pub host: &'a dyn Host,
    /// argv without the program (`process.argv.slice(2)`).
    pub args: &'a [String],
}

impl Ctx<'_> {
    /// Whether what `createProgress` draws here is known: always off a terminal, else a colored
    /// or plain run of known width, not on the Linux console (ora has other symbols for it).
    pub fn draws_progress(&self) -> bool {
        !self.host.stdout_is_tty()
            || (!uncolored() && self.host.var("TERM").as_deref() != Some("linux"))
    }

    /// `path.resolve(p)` against `process.cwd()`.
    pub fn resolve(&self, path: &str) -> Option<String> {
        Some(db_rs::paths::posix_resolve(&self.host.cwd()?, path))
    }
}

impl db_rs::paths::Env for Ctx<'_> {
    fn var(&self, name: &str) -> Option<String> {
        self.host.var(name)
    }
}

/// What an action wrote to stdout or stderr, and when: on a terminal both show in one order.
#[derive(Default)]
pub struct Stream {
    text: String,
    /// (tick, start) of each write.
    writes: Vec<(u64, usize)>,
    /// A spinner hid the cursor: it is shown again when the process ends (`restore-cursor`).
    cursor_hidden: bool,
}

impl Stream {
    fn push_str(&mut self, text: &str) {
        thread_local! {
            static TICK: Cell<u64> = const { Cell::new(0) };
        }
        TICK.set(TICK.get() + 1);
        self.writes.push((TICK.get(), self.text.len()));
        self.text.push_str(text);
    }

    fn push(&mut self, c: char) {
        self.push_str(c.encode_utf8(&mut [0; 4]));
    }

    fn prepend(&mut self, text: &str) {
        for (_, start) in &mut self.writes {
            *start += text.len();
        }
        self.writes.insert(0, (0, 0));
        self.text.insert_str(0, text);
    }
}

impl From<String> for Stream {
    fn from(text: String) -> Self {
        let mut stream = Stream::default();
        stream.push_str(&text);
        stream
    }
}

impl std::ops::Deref for Stream {
    type Target = str;
    fn deref(&self) -> &str {
        &self.text
    }
}

/// What an action printed and its exit code.
pub struct Printed {
    pub stdout: Stream,
    pub stderr: Stream,
    pub code: u8,
    /// The output goes through `ui.theme` in a way Rust does not color yet (an action whose
    /// styles are not checked, or a run Rust does not color): printed only when the run is plain.
    pub themed: bool,
}

impl Printed {
    /// The writes in order, as (to stderr, bytes), and both texts.
    pub(crate) fn into_parts(mut self) -> (Vec<(bool, usize)>, String, String) {
        if self.stderr.cursor_hidden {
            self.stderr.push_str("\x1b[?25h");
        }
        let mut writes = Vec::new();
        for (stream, to_stderr) in [(&self.stdout, false), (&self.stderr, true)] {
            let ends = stream.writes.iter().skip(1).map(|(_, start)| *start);
            let ends = ends.chain([stream.text.len()]);
            for (&(tick, start), end) in stream.writes.iter().zip(ends) {
                writes.push((tick, to_stderr, end - start));
            }
        }
        writes.sort_unstable();
        let order = writes
            .into_iter()
            .map(|(_, to_stderr, len)| (to_stderr, len));
        (order.collect(), self.stdout.text, self.stderr.text)
    }
}

/// Runs the action at `call.path`, or `None` when it is not ported. A run about to be handed back
/// after it refused a plugin source ends with that error instead (ADR-028).
pub fn run(call: &ActionCall, host: &mut dyn Host, args: &[String]) -> Option<Printed> {
    take_refusal();
    UNANSWERED.take();
    let next = ask::fill(call, &Ctx { host, args });
    let mut args = args.to_vec();
    let asked = match next {
        None => None,
        Some(ask::Next::Stop(printed)) => return Some(printed),
        Some(ask::Next::Run { call, settled }) => {
            if settled {
                args.push("--no-interactive".to_owned());
            }
            Some(call)
        }
    };
    let printed = answer(asked.as_ref().unwrap_or(call), host, &args);
    let Some(refusal) = take_refusal() else {
        return printed.or_else(|| output_format(call).err());
    };
    Some(printed.unwrap_or_else(|| thrown(&mcp::visible(&refusal))))
}

fn answer(call: &ActionCall, host: &mut dyn Host, args: &[String]) -> Option<Printed> {
    let path: Vec<&str> = call.path.iter().map(String::as_str).collect();
    if let ["plugin", command] = path[..]
        && let Err(refusal) = output_format(call)
        && let Some(refused) = plugin::refuses_format(command, call, host)
    {
        return refused.then_some(refusal);
    }
    match path.as_slice() {
        ["help"] => Some(help::help(call, &crate::help_theme(host, args))),
        ["help", "scenario"] => Some(help::scenario(call)),
        ["config", "show"] => config::show(call, &Ctx { host, args }),
        ["config", "validate"] => config::validate(call, &Ctx { host, args }),
        ["config", "init"] => config::init(call, &Ctx { host, args }),
        ["lock", "export"] => lock::export(call, &Ctx { host, args }),
        ["targets"] => targets::targets(call, host),
        ["pack"] => pack::pack(call, &Ctx { host, args }),
        ["apply"] => apply::apply(call, &Ctx { host, args }),
        ["install"] => apply::install(call, &Ctx { host, args }),
        ["compile"] => apply::compile(call, &Ctx { host, args }),
        ["add"] => init::add(call, &Ctx { host, args }),
        ["mirror"] => mirror::mirror(call, &Ctx { host, args }),
        ["migrate", "export"] => migrate::export(call, &Ctx { host, args }),
        ["migrate", "import"] => migrate::import(call, &Ctx { host, args }),
        ["migrate", "resolve-order"] => migrate::resolve_order(call, &Ctx { host, args }),
        ["resource", "sync"] => {
            with_selector_notices(false, || resource::sync(call, &Ctx { host, args }))
        }
        ["audit"] => audit::audit(call, &Ctx { host, args }),
        ["approve"] => trust::approve(call, &Ctx { host, args }),
        ["deny"] => trust::deny(call, &Ctx { host, args }),
        ["policy", "explain"] => trust::explain(call, &Ctx { host, args }),
        ["resource", "list"] => resource::list(call, &Ctx { host, args }),
        ["resource", "show"] => {
            with_selector_notices(true, || resource_show::show(call, &Ctx { host, args }))
        }
        ["resource", "delete"] => {
            with_selector_notices(true, || resource::delete(call, &Ctx { host, args }))
        }
        ["resource", "scope"] => {
            with_selector_notices(true, || resource::scope(call, &Ctx { host, args }))
        }
        ["resource", "directories", "list"] => directories::list(call, &Ctx { host, args }),
        ["resource", "directories", "add"] => directories::add(call, &Ctx { host, args }),
        ["resource", "directories", "remove"] => directories::remove(call, &Ctx { host, args }),
        ["resource", "directories", "rescan"] => directories::rescan(call, &Ctx { host, args }),
        ["profile", "add-resource"] => with_selector_notices(true, || {
            profile_live::add_resource(call, &Ctx { host, args })
        }),
        ["profile", "commit-resource"] => with_selector_notices(true, || {
            profile_live::commit_resource(call, &Ctx { host, args })
        }),
        ["profile", "remove-resource"] => with_selector_notices(true, || {
            profile_live::remove_resource(call, &Ctx { host, args })
        }),
        ["profile", "add-all-resources"] => {
            profile_live::add_all_resources(call, &Ctx { host, args })
        }
        ["profile", "restore-file"] => profile_live::restore_file(call, &Ctx { host, args }),
        ["profile", "file-diff"] => profile_live::file_diff(call, &Ctx { host, args }),
        ["profile", "duplicate"] => profile_copy::duplicate(call, &Ctx { host, args }),
        ["profile", "detach"] => profile_copy::detach(call, &Ctx { host, args }),
        ["__complete"] => completion::complete(call, &Ctx { host, args }),
        ["init", "completion"] => Some(completion::script(call)),
        ["init"] => init::init(call, &Ctx { host, args }),
        ["scan"] => scan::scan(call, &Ctx { host, args }),
        ["plugin", "list"] => plugin::list(call, &Ctx { host, args }),
        ["plugin", "show"] => plugin::show(call, &Ctx { host, args }),
        ["plugin", "versions"] => plugin::versions(call, &Ctx { host, args }),
        ["plugin", "doctor"] => plugin::doctor(call, &Ctx { host, args }),
        ["plugin", "search"] => marketplace::search(call, &Ctx { host, args }),
        ["plugin", "check"] => plugin_origin::check(call, &Ctx { host, args }),
        ["plugin", "update"] => plugin_origin::update(call, &Ctx { host, args }),
        ["plugin", "why"] => plugin::why(call, &Ctx { host, args }),
        ["plugin", "add"] => plugin_add::add(call, &Ctx { host, args }),
        ["plugin", "editor"] => plugin_editor::editor(call, &Ctx { host, args }),
        ["plugin", "edit"] => plugin_edit::edit(call, &Ctx { host, args }),
        ["plugin", "publish"] => plugin_publish::publish(call, &Ctx { host, args }),
        ["plugin", "delete"] => plugin_write::delete(call, &Ctx { host, args }),
        ["plugin", "cut"] => plugin_write::cut(call, &Ctx { host, args }),
        ["plugin", "fork"] => plugin_write::fork(call, &Ctx { host, args }),
        ["plugin", "rollback"] => plugin_write::rollback(call, &Ctx { host, args }),
        ["plugin", "diff"] => plugin_check::diff(call, &Ctx { host, args }),
        ["plugin", "validate"] => plugin_validate::validate(call, &Ctx { host, args }),
        ["plugin", "validate-package"] => {
            plugin_validate::validate_package(call, &Ctx { host, args })
        }
        ["plugin", "publish", "plan"] => plugin_publish::plan(call, &Ctx { host, args }),
        ["profile", "publish"] => plugin_publish::publish_profile(call, &Ctx { host, args }),
        ["plugin", "create"] => create::plugin_create(call, &Ctx { host, args }),
        ["plugin", "from-project"] => create::plugin_from_project(call, &Ctx { host, args }),
        ["profile", "create"] => profile_create::profile_create(call, &Ctx { host, args }),
        ["profile", "delete"] => profile_create::profile_delete(call, &Ctx { host, args }),
        ["history"] => history::history(call, &Ctx { host, args }),
        ["revert"] => history::revert(call, &Ctx { host, args }),
        ["status"] => status::status(call, &Ctx { host, args }),
        ["environment", "list"] => environment::list(call, &Ctx { host, args }),
        ["environment", "show"] => environment::show(call, &Ctx { host, args }),
        ["environment", "status"] => environment::status(call, &Ctx { host, args }),
        ["marketplace", "add"] => marketplace_edit::add(call, &Ctx { host, args }),
        ["marketplace", "remove"] => marketplace_edit::remove(call, &Ctx { host, args }),
        ["marketplace", "list"] => marketplace::list(call, &Ctx { host, args }),
        ["marketplace", "show"] => marketplace::show(call, &Ctx { host, args }),
        ["profile", "list"] => profile::list(call, &Ctx { host, args }),
        ["profile", "show"] => profile::show(call, &Ctx { host, args }),
        ["profile", "switch"] => profile::use_or_switch(call, &Ctx { host, args }, true),
        ["profile", "status"] => profile::status(call, &Ctx { host, args }),
        ["profile", "preview"] => profile_preview::preview(call, &Ctx { host, args }),
        ["profile", "stash"] => profile_stash::push(call, &Ctx { host, args }),
        ["profile", "stash", "list"] => profile_stash::list(call, &Ctx { host, args }),
        ["profile", "stash", "pop"] => profile_stash::restore(call, &Ctx { host, args }, true),
        ["profile", "stash", "apply"] => profile_stash::restore(call, &Ctx { host, args }, false),
        ["profile", "use"] => profile::use_profile(call, &Ctx { host, args }),
        ["plugin" | "profile", "pull"] => plugin_pull::pull(call, &Ctx { host, args }),
        ["plugin", "auto-update"] => plugin_catalog::auto_update(call, &Ctx { host, args }),
        ["plugin", "catalog"] => plugin_catalog::bare(&Ctx { host, args }),
        ["plugin", "catalog", "list"] => plugin_catalog::list(call, &Ctx { host, args }),
        ["plugin", "catalog", "connect"] => plugin_catalog::connect(call, &Ctx { host, args }),
        ["plugin", "catalog", "disconnect"] => {
            plugin_catalog::disconnect(call, &Ctx { host, args })
        }
        ["plugin", "catalog", "register"] => plugin_catalog::register(call, &Ctx { host, args }),
        ["plugin", "catalog", "unregister"] => {
            plugin_catalog::unregister(call, &Ctx { host, args })
        }
        ["plugin", "catalog", "registered"] => {
            plugin_catalog::registered(call, &Ctx { host, args })
        }
        ["plugin", "catalog", "bindings"] => plugin_catalog::bindings(call, &Ctx { host, args }),
        ["environment", "edit"] => environment_write::edit(call, &Ctx { host, args }),
        ["environment", "create"] => environment_write::create(call, &Ctx { host, args }),
        ["environment", "delete"] => environment_write::delete(call, &Ctx { host, args }),
        ["environment", "use"] => environment_write::use_environment(call, &Ctx { host, args }),
        ["use"] => config::use_project(call, &Ctx { host, args }),
        ["mcp", "search"] => mcp::search(call, &Ctx { host, args }),
        ["mcp", "list"] => mcp::list(call, &Ctx { host, args }),
        ["mcp", "show"] => mcp::show(call, &Ctx { host, args }),
        ["mcp", "install"] => mcp::install(call, &Ctx { host, args }),
        ["auth", "login"] => auth::login(call, &Ctx { host, args }),
        ["auth", "status"] => auth::status(call, &Ctx { host, args }),
        ["auth", "logout"] => auth::logout(call, &Ctx { host, args }),
        ["auth", "orgs"] => auth::orgs(call, &Ctx { host, args }),
        ["github", "login"] => github::login(&Ctx { host, args }),
        ["github", "status"] => github::status(call, &Ctx { host, args }),
        ["github", "logout"] => github::logout(&Ctx { host, args }),
        ["notifications"] | ["notifications", "list"] => {
            notifications::list(call, &Ctx { host, args })
        }
        ["notifications", "read"] => notifications::read(call, &Ctx { host, args }),
        ["notifications", "prune"] => notifications::prune(call, &Ctx { host, args }),
        ["open"] => open::open(call, &Ctx { host, args }),
        ["doctor"] => doctor::doctor(call, &Ctx { host, args }),
        ["harness", "list"] => harness::list(call),
        ["harness", "set"] => harness::set(call, &Ctx { host, args }),
        ["harness", "status"] => harness::status(call, host),
        ["harness", "sync"] => harness::sync(call, &Ctx { host, args }),
        ["harness", "project", "set"] => harness::project_set(call, &Ctx { host, args }),
        ["harness", "project", "status"] => harness::project_status(call, host),
        _ => None,
    }
}

/// Runs an action that resolves resource selectors, then warns of the deprecated ones it read
/// (`plugin_pin:`), as `runHarnesstapCli` does once the action returns. `styled`: the notices
/// are printed in color too (recorded for `resource show`, `delete` and `scope`).
fn with_selector_notices(
    styled: bool,
    action: impl FnOnce() -> Option<Printed>,
) -> Option<Printed> {
    models_rs::services::resource_selector::take_selector_deprecations();
    let mut out = action()?;
    selector_notices(&mut out, styled);
    Some(out)
}

/// `ui.warn` for each deprecated selector resolved since the last call. An action that writes
/// calls it before it checks [`Ctx::answers`], since the notices theme its output.
fn selector_notices(out: &mut Printed, styled: bool) {
    for notice in models_rs::services::resource_selector::take_selector_deprecations() {
        out.warn(&notice);
        out.themed |= !styled || uncolored();
    }
}

/// A string option value (`opts.<key>`).
pub(crate) fn opt_str<'a>(call: &'a ActionCall, key: &str) -> Option<&'a str> {
    call.opts().get(key).and_then(Value::as_str)
}

thread_local! {
    static THEME: Cell<Option<Theme>> = const { Cell::new(None) };
}

/// Text from a file or the library, safe to show ([`mcp::undriven`]).
pub(crate) fn shown(text: &str) -> String {
    mcp::undriven(text)
}

/// The theme `ui` lines of this run are styled with; `None` when colors are on but Rust does
/// not color this run (see `lib.rs`), which hands back every themed output.
pub(crate) fn set_theme(theme: Option<Theme>) {
    THEME.set(theme);
}

pub(super) fn theme() -> Theme {
    THEME.get().unwrap_or_default()
}

/// Whether a [`Printed::styled`] output is themed: Rust cannot color this run.
pub(crate) fn uncolored() -> bool {
    THEME.get().is_none()
}

/// A started `createProgress` (`src/ui/progress.ts`), as ora 9 shows it on stderr.
#[must_use]
pub enum Progress {
    /// Off a terminal: only the verdict shows.
    Off,
    /// ora is not interactive (`TERM=dumb`, `CI`, stderr off a terminal): the text was a line.
    Line,
    /// A drawn frame and how many rows it is high.
    // ponytail: one frame, never animated. Rust prints once the action is over, so nobody would
    // see it turn; write to the terminal as the action runs if one gets slow enough to matter.
    Frame(String, usize),
}

/// `createProgress`. An action that calls it checks [`Ctx::draws_progress`] before it writes.
impl Printed {
    fn progress(&mut self, ctx: &Ctx, text: &str) -> Progress {
        let host = ctx.host;
        if !host.stdout_is_tty() || host.var("NODE_ENV").as_deref() == Some("test") {
            return Progress::Off;
        }
        let interactive = host.stderr_is_tty()
            && host.var("TERM").as_deref() != Some("dumb")
            && host.var("CI").is_none();
        if !interactive {
            self.stderr.push_str(&format!("- {text}\n"));
            return Progress::Line;
        }
        // chalk's level: ora does not read NO_COLOR.
        let frame = match theme().level {
            0 => "\u{280b}",
            _ => "\x1b[36m\u{280b}\x1b[39m",
        };
        let frame = format!("\x1b[?2026h\x1b[1G{frame} {text}\x1b[?2026l");
        self.stderr.push_str(&format!("\x1b[?25l{frame}"));
        self.stderr.cursor_hidden = true;
        let columns = theme().columns.map_or(80, |c| c.max(1) as usize);
        let rows = (ui_rs::width::string_width(text) + 2).div_ceil(columns);
        Progress::Frame(frame, rows.max(1))
    }

    /// `console.warn(line)` while `progress` runs: ora writes above its frame.
    fn warn_above(&mut self, progress: &Progress, line: &str) {
        let line = match progress {
            Progress::Frame(frame, rows) => format!("{}{line}\n{frame}", cleared(*rows)),
            _ => format!("{line}\n"),
        };
        self.stderr.push_str(&line);
    }

    /// `createProgress(text)`, then `stop()` before `printed`, which follows it.
    fn after_progress(ctx: &Ctx, text: &str, mut printed: Printed) -> Printed {
        let mut out = Printed {
            code: printed.code,
            themed: printed.themed,
            ..Printed::ui()
        };
        let progress = out.progress(ctx, text);
        out.stop(progress);
        out.stderr.cursor_hidden |= std::mem::take(&mut printed.stderr.cursor_hidden);
        let (order, stdout, stderr) = printed.into_parts();
        let (mut stdout, mut stderr) = (stdout.as_str(), stderr.as_str());
        for (to_stderr, len) in order {
            let (from, to) = match to_stderr {
                true => (&mut stderr, &mut out.stderr),
                false => (&mut stdout, &mut out.stdout),
            };
            let (text, rest) = from.split_at(len);
            to.push_str(text);
            *from = rest;
        }
        out
    }

    /// `succeed(verdict)`: ora's own line on stderr on a terminal, else `ui.success`'s.
    fn succeed(&mut self, ctx: &Ctx, progress: Progress, verdict: &str) {
        if matches!(progress, Progress::Off) {
            return self.success(verdict);
        }
        self.stop(progress);
        // Node's `hasColors()`, unlike the frame: log-symbols reads NO_COLOR.
        let symbol = match ui_rs::color::node_color_depth(&|name| ctx.host.var(name), None) {
            1 => "\u{2714}",
            _ => "\x1b[32m\u{2714}\x1b[39m",
        };
        self.stderr.push_str(&format!("{symbol} {verdict}\n"));
    }

    /// `stop()`: the frame is cleared.
    fn stop(&mut self, progress: Progress) {
        if let Progress::Frame(_, rows) = progress {
            self.stderr.push_str(&format!("{}\x1b[?25h", cleared(rows)));
        }
    }
}

/// ora's `clear()` of a frame this many rows high.
fn cleared(rows: usize) -> String {
    format!("\x1b[1G\x1b[0K{}", "\x1b[1A\x1b[0K".repeat(rows - 1))
}

/// Lines printed through `ui` (`src/ui/status.ts`, `kv.ts`), styled with the run's theme.
impl Printed {
    /// Themed: a colored run goes to the original (output whose styles are not checked yet).
    fn ui() -> Self {
        Printed {
            stdout: Stream::default(),
            stderr: Stream::default(),
            code: 0,
            themed: true,
        }
    }

    /// Only the `ui` lines below and plain text: printed in color as well.
    fn styled() -> Self {
        Printed {
            themed: uncolored(),
            ..Self::ui()
        }
    }

    /// `console.log(line)`.
    fn log(&mut self, line: &str) {
        self.stdout.push_str(line);
        self.stdout.push('\n');
    }

    /// `ui.success`.
    fn success(&mut self, message: &str) {
        self.log(&render_success(&theme(), message, None));
    }

    /// `ui.warn`.
    fn warn(&mut self, message: &str) {
        self.log(&render_warn(&theme(), message, None));
    }

    /// `ui.danger` (stderr).
    fn danger(&mut self, message: &str) {
        self.stderr.push_str(&format!(
            "{}\n",
            render_danger(&theme(), message, None, None)
        ));
    }

    /// `ui.hint`.
    fn hint(&mut self, message: &str) {
        self.log(&render_hint(&theme(), message));
    }

    /// `ui.info` and `ui.dim`.
    fn info(&mut self, message: &str) {
        self.log(&theme().style(Token::Info, message));
    }

    /// `console.log(ui.theme.muted(line))`.
    fn muted(&mut self, line: &str) {
        self.log(&theme().style(Token::Muted, line));
    }

    /// `ui.kvBlock` rows with the default key width and indent.
    fn kv(&mut self, key: &str, value: &str) {
        self.log(&render_kv(&theme(), key, value, 20, 2));
    }
}

/// `fail(message, { hints })` (`src/cli/shared.ts`), exit code 1.
pub(crate) fn fail(message: &str, hints: &[&str]) -> Printed {
    let error = crate::ensure_error_prefix(message);
    let mut stderr = format!("{error}\n");
    let mut printed = vec![error];
    for hint in hints {
        if emit_rs::js::trim(hint).is_empty() {
            continue;
        }
        let key = crate::ensure_error_prefix(hint);
        if printed.contains(&key) {
            continue;
        }
        printed.push(key);
        stderr.push_str(hint);
        stderr.push('\n');
    }
    Printed {
        stdout: Stream::default(),
        stderr: stderr.into(),
        code: 1,
        themed: false,
    }
}

/// `failCaught` of a plain `Error` thrown by an action (no hint).
pub(crate) fn thrown(message: &str) -> Printed {
    Printed {
        stdout: Stream::default(),
        stderr: format!("{}\n", crate::ensure_error_prefix(message)).into(),
        code: 1,
        themed: false,
    }
}

#[derive(Clone, Copy)]
pub(crate) enum Format {
    Human,
    Json,
}

/// `parseOutputFormat` (`src/utils/output-format.ts`).
pub(crate) fn output_format(call: &ActionCall) -> Result<Format, Printed> {
    match call.opts().get("format") {
        None | Some(Value::Null) => Ok(Format::Human),
        Some(Value::String(s)) if s.is_empty() || s == "human" => Ok(Format::Human),
        Some(Value::String(s)) if s == "json" => Ok(Format::Json),
        Some(other) => {
            let shown = other
                .as_str()
                .map_or_else(|| emit_rs::js::to_string(other), str::to_string);
            Err(thrown(&format!(
                "Invalid --format value: {shown}. Use human or json."
            )))
        }
    }
}

/// `printJson`: `JSON.stringify(value, jsonReplacer, 2)` and a newline.
pub(crate) fn print_json(value: &Value) -> Printed {
    Printed {
        stdout: format!("{}\n", emit_rs::json::stringify(value, "  ")).into(),
        stderr: Stream::default(),
        code: 0,
        themed: false,
    }
}
