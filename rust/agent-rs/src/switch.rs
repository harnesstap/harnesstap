//! `/v1/switch` (`src/agent/switch-registry.ts`, `switch-orchestrator.ts` and the switch handlers
//! of `src/agent/routes.ts`): a profile switch runs after its request was answered, and its steps
//! are followed on `/v1/switch/:id/events`.
//!
//! [`handle_switch`] checks the request and reserves the one running switch; the server then calls
//! [`run_pending`] on a thread of its own. Unlike the original, checking that no switch runs and
//! reserving it is one step (two requests at the same time cannot both start), a cancel is either
//! refused or honoured, never accepted and then ignored, and a late subscriber gets the real final
//! event.

use std::sync::Mutex;

use db_rs::paths::{harnesstap_dir, posix_join};
use fs_layer_rs::profile_apply_lock::{LockRefused, ProfileApplyLock};
use js_json_rs::JsonValue;
use plugin_model_rs::profile::active_profile_name;
use serde_json::{Map, Value, json};
use serializers_rs::materialize::{ConflictPolicy, plan_materialization_conflicts};
use serializers_rs::profile_apply::{
    ProfileApply, ProfileApplyError, ProfileApplyOptions, apply_profile, dry_run_profile,
};

use crate::state::locked;
use crate::{Ctx, Request, Response, auth, body, boot, host_pins, project_use};

/// How many finished switches stay readable.
const KEPT_SESSIONS: usize = 20;

/// Called with each event; `false` when its reader is gone.
pub type Subscriber = Box<dyn Fn(&Value) -> bool + Send>;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scope {
    Home,
    Project,
    Both,
}

impl Scope {
    fn as_str(self) -> &'static str {
        match self {
            Scope::Home => "home",
            Scope::Project => "project",
            Scope::Both => "both",
        }
    }
}

/// `AgentSwitchRequest`.
#[derive(Debug, Clone)]
struct SwitchRequest {
    profile: String,
    scope: Scope,
    /// `resolve(projectPath)`, `None` when the request has none.
    project_path: Option<String>,
    confirm_owned_overwrite: bool,
    harness: Option<String>,
    force_remove: bool,
}

struct Session {
    id: String,
    cancel_requested: bool,
    step_in_progress: bool,
    events: Vec<Value>,
    /// The `result` event, once the switch is over.
    last: Option<Value>,
    subscribers: Vec<Subscriber>,
}

#[derive(Default)]
struct Inner {
    sessions: Vec<Session>,
    active: Option<String>,
    /// The accepted switch [`run_pending`] has not taken yet.
    pending: Option<SwitchRequest>,
}

/// The switches of one running sidecar.
#[derive(Default)]
pub struct Registry(Mutex<Inner>);

impl Registry {
    /// Takes the one switch slot; `None` when a switch runs already.
    fn reserve(&self) -> Option<String> {
        let mut inner = locked(&self.0);
        if inner.active.is_some() {
            return None;
        }
        let id = uuid::Uuid::new_v4().to_string();
        inner.active = Some(id.clone());
        Some(id)
    }

    /// Frees the slot of a switch that was refused before it started.
    fn release(&self) {
        locked(&self.0).active = None;
    }

    fn accept(&self, id: &str, request: SwitchRequest) {
        let mut inner = locked(&self.0);
        let excess = (inner.sessions.len() + 1).saturating_sub(KEPT_SESSIONS + 1);
        inner.sessions.drain(..excess);
        inner.sessions.push(Session {
            id: id.to_owned(),
            cancel_requested: false,
            step_in_progress: false,
            events: Vec::new(),
            last: None,
            subscribers: Vec::new(),
        });
        inner.pending = Some(request);
    }

    fn take_pending(&self) -> Option<(String, SwitchRequest)> {
        let mut inner = locked(&self.0);
        let request = inner.pending.take()?;
        Some((inner.active.clone()?, request))
    }

    fn with<T>(&self, id: &str, f: impl FnOnce(&mut Session) -> T) -> Option<T> {
        locked(&self.0)
            .sessions
            .iter_mut()
            .find(|s| s.id == id)
            .map(f)
    }

    fn finish(&self, id: &str, result: Value) {
        self.with(id, |session| {
            session.step_in_progress = false;
            for subscriber in session.subscribers.drain(..) {
                subscriber(&result);
            }
            session.last = Some(result);
        });
        let mut inner = locked(&self.0);
        if inner.active.as_deref() == Some(id) {
            inner.active = None;
        }
    }
}

/// `isAgentSwitchInProgress`.
pub fn in_progress(ctx: &Ctx) -> bool {
    locked(&ctx.state.switches.0).active.is_some()
}

/// The answer to a write while a switch runs.
pub fn busy() -> Response {
    Response::json(
        409,
        &json!({
            "error": "switch_in_progress",
            "message": "Another profile switch is already running",
        }),
    )
}

/// The sidecar is about to stop: the running switch, if any, ends before its next step.
pub fn stop(ctx: &Ctx) {
    let mut inner = locked(&ctx.state.switches.0);
    let active = inner.active.clone();
    for session in &mut inner.sessions {
        session.cancel_requested |= active.as_deref() == Some(session.id.as_str());
    }
}

/// Sends the events of the switch `id` to `subscriber`: those so far, then each new one until the
/// `result` event. `false` when there is no such switch.
pub fn subscribe(ctx: &Ctx, id: &str, subscriber: Subscriber) -> bool {
    ctx.state
        .switches
        .with(id, |session| {
            if !session.events.iter().all(&subscriber) {
                return;
            }
            match &session.last {
                Some(last) => {
                    subscriber(last);
                }
                None => session.subscribers.push(subscriber),
            }
        })
        .is_some()
}

/// The `:id` of `/v1/switch/:id/<action>`.
pub fn switch_segment<'a>(path: &'a str, action: &str) -> Option<&'a str> {
    let id = path
        .strip_prefix("/v1/switch/")?
        .strip_suffix(action)?
        .strip_suffix('/')?;
    (!id.is_empty() && !id.contains('/')).then_some(id)
}

/// The steps one running switch reports.
struct Steps<'a> {
    registry: &'a Registry,
    id: &'a str,
    /// What `switchProfile` returns as `events`.
    home: Vec<Value>,
}

impl Steps<'_> {
    fn emit(&mut self, event: Value) {
        self.registry.with(self.id, |session| push(session, &event));
        self.home.push(event);
    }

    /// Emits a `started` step unless a cancel was accepted before it; `false` then.
    fn start(&mut self, event: Value) -> bool {
        let started = self
            .registry
            .with(self.id, |session| {
                if !session.cancel_requested {
                    push(session, &event);
                }
                !session.cancel_requested
            })
            .unwrap_or(true);
        if started {
            self.home.push(event);
        }
        started
    }
}

fn push(session: &mut Session, event: &Value) {
    session.step_in_progress = event["status"] == "started";
    session.subscribers.retain(|subscriber| subscriber(event));
    session.events.push(event.clone());
}

fn step(step: &str, status: &str, profile: Option<&str>) -> Value {
    let mut event = json!({ "step": step, "status": status });
    if let Some(profile) = profile {
        event["profile_name"] = json!(profile);
    }
    event
}

fn failed_step(name: &str, profile: &str, error: &str) -> Value {
    let mut event = step(name, "failed", Some(profile));
    event["error"] = json!(error);
    event
}

/// What a client reads of a failed apply. A case the Rust apply does not cover says so.
pub fn apply_error(e: ProfileApplyError) -> String {
    match e {
        ProfileApplyError::Thrown { message, .. } => message,
        ProfileApplyError::Held(message) => {
            let what = message
                .strip_prefix(serializers_rs::HELD_PREFIX)
                .unwrap_or(&message);
            format!("HarnessTap cannot do this yet: {what}")
        }
    }
}

pub fn lock_error(e: LockRefused) -> String {
    match e {
        LockRefused::Busy(message) => message,
        LockRefused::Io(e) => e.to_string(),
    }
}

/// `process.cwd()`.
pub fn cwd() -> String {
    std::env::current_dir()
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_else(|_| "/".to_owned())
}

/// `useProfileCommandUnlocked`: the apply, then the active profile recorded.
pub fn use_unlocked(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    selector: &str,
    options: &ProfileApplyOptions,
) -> Result<ProfileApply, String> {
    host_pins::install_for(ctx, mctx, selector, options.any_plugin)?;
    let mut warnings = Vec::new();
    let run = apply_profile(mctx, selector, options, &mut warnings);
    for warning in &warnings {
        eprintln!("{warning}");
    }
    let run = run.map_err(apply_error)?;
    if !run.cancelled {
        let path = posix_join(&[&harnesstap_dir(ctx.env), "active-profile.json"]);
        let text = emit_rs::json::to_file_string(&json!({ "name": run.profile_name }));
        std::fs::write(path, text).map_err(|e| e.to_string())?;
    }
    Ok(run)
}

pub fn replace_options<'a>(
    harness: Option<&'a str>,
    force_remove: bool,
    cwd: &'a str,
) -> ProfileApplyOptions<'a> {
    ProfileApplyOptions {
        harness,
        conflict_policy: ConflictPolicy::Replace,
        pull: Some(false),
        any_plugin: false,
        force_unicode: false,
        force_remove,
        pin_skill_emits: None,
        merge_live_skill_markdown: None,
        plan_plugin_folders: false,
        cwd,
    }
}

fn error(status: u16, code: &str, message: &str) -> Response {
    Response::json(status, &json!({ "error": code, "message": message }))
}

/// The refusal of an apply that would replace files another apply owns.
pub fn confirmation_required(conflicts: &Value) -> Response {
    Response::json(
        409,
        &json!({
            "error": "owned_overwrite_confirmation_required",
            "message": "Owned-path conflicts would be replaced. Set confirmOwnedOverwrite to proceed.",
            "conflicts": conflicts,
        }),
    )
}

/// `parseSwitchRequest`.
fn parse(body: &JsonValue) -> Result<SwitchRequest, Response> {
    let refuse = |code: &str| Response::json(400, &json!({ "error": code }));
    if !matches!(body, JsonValue::Object(_)) {
        return Err(refuse("invalid_body"));
    }
    let text = |key: &str| match body.get(key) {
        Some(JsonValue::String(s)) if !s.is_empty() => Some(s.clone()),
        _ => None,
    };
    let set = |key: &str| matches!(body.get(key), Some(JsonValue::Bool(true)));
    let profile = text("profile")
        .map(|p| emit_rs::js::trim(&p).to_owned())
        .filter(|p| !p.is_empty())
        .ok_or_else(|| refuse("invalid_profile"))?;
    let scope = match text("scope").as_deref() {
        Some("home") => Scope::Home,
        Some("project") => Scope::Project,
        Some("both") => Scope::Both,
        _ => {
            return Err(error(
                400,
                "invalid_scope",
                "scope must be home, project, or both",
            ));
        }
    };
    let project_path =
        text("projectPath").filter(|p| scope == Scope::Home || !emit_rs::js::trim(p).is_empty());
    if scope != Scope::Home && project_path.is_none() {
        return Err(error(
            400,
            "missing_project_path",
            "projectPath is required when scope is project or both",
        ));
    }
    Ok(SwitchRequest {
        profile,
        scope,
        project_path: project_path.map(|p| {
            if scope == Scope::Home {
                p
            } else {
                serializers_rs::js::resolve(&[&cwd(), &p])
            }
        }),
        confirm_owned_overwrite: set("confirmOwnedOverwrite"),
        harness: text("harness"),
        force_remove: set("forceRemove"),
    })
}

/// [`owned_overwrite`] for a switch.
fn owned_conflicts(ctx: &Ctx, request: &SwitchRequest) -> Result<Option<Value>, String> {
    let db = boot::open_library(ctx.env)?;
    let mctx = boot::model(&db, ctx.env);
    let cwd = cwd();
    let options = replace_options(request.harness.as_deref(), false, &cwd);
    host_pins::install_for(ctx, &mctx, &request.profile, false)?;
    owned_overwrite(ctx, &mctx, &request.profile, options)
}

/// `detectProfileOwnedOverwriteConflicts`, with the original's key order; `None` without any.
pub fn owned_overwrite(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    selector: &str,
    options: ProfileApplyOptions,
) -> Result<Option<Value>, String> {
    let options = ProfileApplyOptions {
        conflict_policy: ConflictPolicy::Prompt,
        plan_plugin_folders: true,
        ..options
    };
    let preview =
        dry_run_profile(mctx, selector, &options, &mut Vec::new()).map_err(apply_error)?;
    let home = crate::health::resolve_home_root_in(ctx.env);
    let conflicts: Vec<_> = plan_materialization_conflicts(mctx, &preview.expected_files, &home)
        .map_err(|e| e.to_string())?
        .into_iter()
        .filter(|c| !c.owners.is_empty())
        .collect();
    if conflicts.is_empty() {
        return Ok(None);
    }
    let owner = |owner: &Value| {
        let mut out = Map::new();
        for key in ["snapshot_id", "platform_id", "plugin_name"] {
            out.insert(key.to_owned(), owner[key].clone());
        }
        if let Some(version) = owner["plugin_version"].as_str().filter(|v| !v.is_empty()) {
            out.insert("plugin_version".to_owned(), json!(version));
        }
        Value::Object(out)
    };
    Ok(Some(json!({
        "paths": conflicts.iter().map(|c| &c.path).collect::<Vec<_>>(),
        "conflicts": conflicts.iter().map(|c| json!({
            "path": c.path,
            "owners": c.owners.iter().map(owner).collect::<Vec<_>>(),
        })).collect::<Vec<_>>(),
    })))
}

/// `handleSwitch`. After a 202 the server calls [`run_pending`].
pub fn handle_switch(request: &Request, ctx: &Ctx) -> Response {
    if let Some(refused) = auth::require_agent_bearer_auth(request, ctx.token) {
        return refused;
    }
    let Some(body) = body::request_json(request) else {
        return Response::json(400, &json!({ "error": "invalid_json" }));
    };
    let parsed = match parse(&body) {
        Ok(parsed) => parsed,
        Err(refused) => return refused,
    };
    let registry = &ctx.state.switches;
    let Some(id) = registry.reserve() else {
        return busy();
    };
    let conflicts = if parsed.confirm_owned_overwrite || parsed.scope == Scope::Project {
        Ok(None)
    } else {
        // A panic must not keep the slot taken.
        std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            owned_conflicts(ctx, &parsed)
        }))
        .unwrap_or_else(|_| Err("The switch could not be checked".to_owned()))
    };
    match conflicts {
        Ok(None) => {
            registry.accept(&id, parsed);
            Response::json(202, &json!({ "id": id }))
        }
        Ok(Some(conflicts)) => {
            registry.release();
            confirmation_required(&conflicts)
        }
        Err(message) => {
            registry.release();
            error(400, "switch_failed", &message)
        }
    }
}

/// `handleSwitchCancel`.
pub fn handle_switch_cancel(request: &Request, id: &str, ctx: &Ctx) -> Response {
    if let Some(refused) = auth::require_agent_bearer_auth(request, ctx.token) {
        return refused;
    }
    ctx.state
        .switches
        .with(id, |session| {
            if session.last.is_some() {
                error(404, "already_done", "Switch is already complete")
            } else if session.step_in_progress {
                error(
                    409,
                    "apply_in_progress",
                    "Cancel is disabled while an apply step is running",
                )
            } else {
                session.cancel_requested = true;
                Response::json(200, &json!({ "cancelled": true }))
            }
        })
        .unwrap_or_else(|| Response::json(404, &json!({ "error": "not_found" })))
}

/// `handleSwitchEvents` for a caller that cannot stream: every event so far. The server streams
/// them with [`subscribe`] instead.
pub fn handle_switch_events(request: &Request, id: &str, ctx: &Ctx) -> Response {
    if let Some(denied) = auth::require_agent_bearer_auth(request, ctx.token) {
        return denied;
    }
    let events = std::sync::Arc::new(Mutex::new(Vec::new()));
    let sink = events.clone();
    let found = subscribe(
        ctx,
        id,
        Box::new(move |event| {
            locked(&sink).extend(sse(event));
            true
        }),
    );
    if !found {
        return Response::json(404, &json!({ "error": "not_found" }));
    }
    let body = std::mem::take(&mut *locked(&events));
    let mut response = Response::empty(200);
    for (name, value) in SSE_HEADERS {
        response.set_header(name, value);
    }
    response.body = body;
    response
}

pub const SSE_HEADERS: [(&str, &str); 2] = [
    ("content-type", "text/event-stream; charset=utf-8"),
    ("cache-control", "no-cache"),
];

/// `formatSseEvent`.
pub fn sse(event: &Value) -> Vec<u8> {
    format!("data: {}\n\n", emit_rs::json::stringify(event, "")).into_bytes()
}

/// Runs the switch accepted last, if it has not run yet. It blocks until the switch is over.
pub fn run_pending(ctx: &Ctx) {
    let registry = &ctx.state.switches;
    let Some((id, request)) = registry.take_pending() else {
        return;
    };
    let mut steps = Steps {
        registry,
        id: &id,
        home: Vec::new(),
    };
    let ran = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        emit_rs::listing::with_order(emit_rs::listing::ListingOrder::Disk, || {
            run(ctx, &request, &mut steps)
        })
    }));
    let result = match ran {
        Ok(Ok(result)) => result,
        Ok(Err(message)) => json!({ "type": "result", "ok": false, "error": message }),
        Err(_) => json!({
            "type": "result", "ok": false, "error": "The switch stopped on an internal error",
        }),
    };
    registry.finish(&id, result);
}

/// `startAgentSwitch`'s background part: the `result` event, or the message of a failure.
fn run(ctx: &Ctx, request: &SwitchRequest, steps: &mut Steps) -> Result<Value, String> {
    let db = boot::open_library(ctx.env)?;
    let mctx = boot::model(&db, ctx.env);
    let mut result = json!({ "scope": request.scope.as_str(), "profile": request.profile });
    if let Some(path) = &request.project_path {
        result["project_path"] = json!(path);
    }
    if request.scope != Scope::Project {
        let home = switch_home(ctx, &mctx, request, steps)?;
        if home["ok"] != true {
            let mut last = json!({ "type": "result", "ok": false });
            if home["cancelled"] == true {
                last["cancelled"] = json!(true);
            }
            last["result"] = home;
            return Ok(last);
        }
        result["home"] = home;
    }
    if let Some(path) = request
        .project_path
        .as_deref()
        .filter(|_| request.scope != Scope::Home)
    {
        let profile = Some(request.profile.as_str());
        if !steps.start(step("apply_project", "started", profile)) {
            steps.emit(step("apply_project", "cancelled", profile));
            return Ok(json!({
                "type": "result", "ok": false, "cancelled": true, "result": { "cancelled": true },
            }));
        }
        result["project"] = project_use::execute(
            ctx,
            &mctx,
            &request.profile,
            path,
            request.harness.as_deref(),
        )?;
        steps.emit(step("apply_project", "completed", profile));
        if let Value::Object(fields) = project_use::trust_fields(ctx, &mctx, path)? {
            for (key, value) in fields {
                result[key] = value;
            }
        }
    }
    steps.emit(step("complete", "completed", Some(&request.profile)));
    Ok(json!({ "type": "result", "ok": true, "result": result }))
}

/// `switchProfile` under the apply lock: the profile is applied, and the one active before is
/// applied again when that fails.
fn switch_home(
    ctx: &Ctx,
    mctx: &models_rs::Ctx,
    request: &SwitchRequest,
    steps: &mut Steps,
) -> Result<Value, String> {
    let _lock = ProfileApplyLock::acquire(ctx.env).map_err(lock_error)?;
    let target = request.profile.as_str();
    let previous =
        active_profile_name(ctx.env).ok_or("active-profile.json is nested too deep to read")?;
    let cancelled = |steps: &Steps| {
        json!({
            "ok": false, "cancelled": true, "previous_profile": previous, "events": steps.home,
        })
    };
    if !steps.start(step("validate_baseline", "started", None)) {
        steps.emit(step("validate_baseline", "cancelled", None));
        return Ok(cancelled(steps));
    }
    steps.emit(step("validate_baseline", "completed", None));
    if !steps.start(step("apply_home", "started", Some(target))) {
        steps.emit(step("apply_home", "cancelled", None));
        return Ok(cancelled(steps));
    }
    let cwd = cwd();
    let options = replace_options(request.harness.as_deref(), request.force_remove, &cwd);
    let error = match use_unlocked(ctx, mctx, target, &options) {
        Ok(run) if run.cancelled => {
            steps.emit(step("apply_home", "cancelled", Some(target)));
            return Ok(cancelled(steps));
        }
        Ok(run) => {
            steps.emit(step("apply_home", "completed", Some(target)));
            steps.emit(step("complete", "completed", Some(target)));
            return Ok(json!({
                "ok": true, "cancelled": false, "previous_profile": previous,
                "apply": run.to_value(false), "events": steps.home,
            }));
        }
        Err(message) => message,
    };
    steps.emit(failed_step("apply_home", target, &error));
    let Some(back_to) = previous.as_deref().filter(|p| *p != target) else {
        return Err(error);
    };
    if !steps.start(step("restore_previous", "started", Some(back_to))) {
        steps.emit(step("restore_previous", "cancelled", Some(back_to)));
        return Ok(cancelled(steps));
    }
    let restored = use_unlocked(ctx, mctx, back_to, &options).and_then(|run| {
        if run.cancelled {
            return Err("Restore apply was cancelled.".to_owned());
        }
        Ok(run)
    });
    match restored {
        Ok(run) => {
            steps.emit(step("restore_previous", "completed", Some(back_to)));
            Ok(json!({
                "ok": false, "cancelled": false, "previous_profile": previous,
                "apply_error": error, "restored": run.to_value(false), "events": steps.home,
            }))
        }
        Err(message) => {
            steps.emit(failed_step("restore_previous", back_to, &message));
            Err(format!(
                "Failed to switch to profile \"{target}\" and could not restore \"{back_to}\"."
            ))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::state::AgentState;
    use crate::test_support::Home;
    use plugin_model_rs::{CreatePluginInput, create_plugin};

    fn home_with_profiles(name: &str, profiles: &[&str]) -> Home {
        let home = Home::new(name);
        std::fs::create_dir_all(home.path().join(".claude")).unwrap();
        home.with(&AgentState::default(), |ctx| {
            let db = boot::open_library(ctx.env).unwrap();
            let mctx = boot::model(&db, ctx.env);
            for profile in profiles {
                create_plugin(
                    &mctx,
                    &CreatePluginInput {
                        name: (*profile).to_owned(),
                        tags: Some(vec!["profile".to_owned()]),
                        ..Default::default()
                    },
                )
                .unwrap();
            }
        });
        let (status, body) = home.send(
            &AgentState::default(),
            "PUT",
            "/v1/harness",
            &json!({ "global": { "registered_harnesses": ["claude-code"] } }),
        );
        assert_eq!(status, 200, "{body}");
        home
    }

    fn start(home: &Home, state: &AgentState, body: Value) -> (u16, Value) {
        home.send(state, "POST", "/v1/switch", &body)
    }

    fn events(home: &Home, state: &AgentState, id: &str) -> Vec<Value> {
        let seen = std::sync::Arc::new(Mutex::new(Vec::new()));
        let sink = seen.clone();
        home.with(state, |ctx| {
            assert!(subscribe(
                ctx,
                id,
                Box::new(move |e| {
                    locked(&sink).push(e.clone());
                    true
                })
            ));
        });
        std::mem::take(&mut *locked(&seen))
    }

    fn run_all(home: &Home, state: &AgentState) {
        home.with(state, run_pending);
    }

    fn active(home: &Home) -> Option<String> {
        std::fs::read_to_string(home.dot().join("active-profile.json")).ok()
    }

    #[test]
    fn a_home_switch_records_the_profile_and_its_steps() {
        let home = home_with_profiles("switch-home", &["one", "two"]);
        let state = AgentState::default();
        let (status, body) = start(
            &home,
            &state,
            json!({ "profile": " one ", "scope": "home" }),
        );
        assert_eq!(status, 202, "{body}");
        let id = body["id"].as_str().unwrap().to_owned();
        // One at a time, until it is over.
        let (status, body) = start(&home, &state, json!({ "profile": "two", "scope": "home" }));
        assert_eq!(
            (status, &body["error"]),
            (409, &json!("switch_in_progress"))
        );
        run_all(&home, &state);
        let steps: Vec<_> = events(&home, &state, &id)
            .iter()
            .map(|e| format!("{} {}", e["step"], e["status"]).replace('"', ""))
            .collect();
        assert_eq!(
            steps,
            [
                "validate_baseline started",
                "validate_baseline completed",
                "apply_home started",
                "apply_home completed",
                "complete completed",
                "complete completed",
                "null null",
            ]
        );
        let last = events(&home, &state, &id).pop().unwrap();
        assert_eq!(last["ok"], true, "{last}");
        assert_eq!(last["result"]["home"]["previous_profile"], Value::Null);
        assert_eq!(active(&home).unwrap(), "{\n  \"name\": \"one\"\n}\n");
        assert!(!home.dot().join("profile-apply.lock").exists());
        let cancel = format!("/v1/switch/{id}/cancel");
        let (status, body) = home.send(&state, "POST", &cancel, &json!({}));
        assert_eq!((status, &body["error"]), (404, &json!("already_done")));
    }

    #[test]
    fn a_cancel_accepted_before_the_first_step_applies_nothing() {
        let home = home_with_profiles("switch-cancel", &["one"]);
        let state = AgentState::default();
        let (_, body) = start(&home, &state, json!({ "profile": "one", "scope": "home" }));
        let id = body["id"].as_str().unwrap().to_owned();
        let cancel = format!("/v1/switch/{id}/cancel");
        let (status, _) = home.send(&state, "POST", &cancel, &json!({}));
        assert_eq!(status, 200);
        run_all(&home, &state);
        let last = events(&home, &state, &id).pop().unwrap();
        assert_eq!(
            (&last["ok"], &last["cancelled"]),
            (&json!(false), &json!(true))
        );
        assert_eq!(active(&home), None);
    }

    #[test]
    fn a_refused_switch_frees_the_slot() {
        let home = home_with_profiles("switch-refused", &["one"]);
        let state = AgentState::default();
        for (body, code) in [
            (json!([]), "invalid_body"),
            (json!({ "profile": " " }), "invalid_profile"),
            (json!({ "profile": "one", "scope": "x" }), "invalid_scope"),
            (
                json!({ "profile": "one", "scope": "both" }),
                "missing_project_path",
            ),
            (
                json!({ "profile": "nope", "scope": "home" }),
                "switch_failed",
            ),
        ] {
            let (status, answer) = start(&home, &state, body);
            assert_eq!((status, &answer["error"]), (400, &json!(code)));
        }
        let (status, _) = start(&home, &state, json!({ "profile": "one", "scope": "home" }));
        assert_eq!(status, 202);
        let (status, _) = home.send(&state, "POST", "/v1/switch/none/cancel", &json!({}));
        assert_eq!(status, 404);
    }

    #[test]
    fn a_failed_apply_restores_the_previous_profile() {
        let home = home_with_profiles("switch-restore", &["one"]);
        let state = AgentState::default();
        start(&home, &state, json!({ "profile": "one", "scope": "home" }));
        run_all(&home, &state);
        let body = json!({ "profile": "nope", "scope": "home", "confirmOwnedOverwrite": true });
        let (status, answer) = start(&home, &state, body);
        assert_eq!(status, 202);
        run_all(&home, &state);
        let last = events(&home, &state, answer["id"].as_str().unwrap())
            .pop()
            .unwrap();
        assert_eq!(last["ok"], false);
        assert_eq!(last["result"]["restored"]["profile_name"], "one", "{last}");
        assert!(active(&home).unwrap().contains("one"));
    }

    #[test]
    fn a_project_switch_imports_what_apm_yml_defines() {
        let home = home_with_profiles("switch-project", &[]);
        let project = home.path().join("project");
        std::fs::create_dir_all(&project).unwrap();
        std::fs::write(
            project.join("apm.yml"),
            "name: demo\nversion: 1.0.0\nprofiles:\n  - name: dev\n    source: inline\n    plugin: demo-dev\n    environment: work\nenvironments:\n  work:\n    values:\n      REGION: eu\nplugins:\n  - name: demo-dev\n    version: 1.0.0\n    tags: [profile]\n    resources:\n      - type: rule\n        name: tidy\n        content: Keep it tidy.\n        metadata:\n          description: Tidy\n          paths: []\n          globs: []\n",
        )
        .unwrap();
        let state = AgentState::default();
        let body = json!({ "profile": "dev", "scope": "project", "projectPath": project });
        let (status, answer) = start(&home, &state, body);
        assert_eq!(status, 202);
        run_all(&home, &state);
        let last = events(&home, &state, answer["id"].as_str().unwrap())
            .pop()
            .unwrap();
        assert_eq!(last["ok"], true, "{last}");
        assert_eq!(last["result"]["project"]["plugin_name"], "demo-dev");
        assert_eq!(last["result"]["optedIn"], false);
        assert!(active(&home).unwrap().contains("demo-dev"));
        let environment = home.dot().join("active-environment.json");
        assert!(
            std::fs::read_to_string(environment)
                .unwrap()
                .contains("work")
        );
    }
}
