//! chalk 5's bundled `supports-color`: the level chalk takes for stdout at startup.

use crate::width::is_js_space;
use regex::Regex;
use std::sync::LazyLock;

/// `Number.parseInt(value, 10)`, NaN when there are no digits.
pub(crate) fn js_parse_int(value: &str) -> f64 {
    let t = value.trim_start_matches(is_js_space);
    let (sign, digits) = match t.as_bytes().first() {
        Some(b'-') => (-1.0, &t[1..]),
        Some(b'+') => (1.0, &t[1..]),
        _ => (1.0, t),
    };
    let run: Vec<u8> = digits.bytes().take_while(u8::is_ascii_digit).collect();
    if run.is_empty() {
        return f64::NAN;
    }
    sign * run.iter().fold(0.0, |n, d| n * 10.0 + f64::from(d - b'0'))
}

/// `Number(part)` for an `os.release()` part. ponytail: digits and dots only; other
/// numeric syntax (`0x`, exponents) is NaN here, which no real release string uses.
fn js_number(part: Option<&str>) -> f64 {
    let Some(t) = part.map(|p| p.trim_matches(is_js_space)) else {
        return f64::NAN;
    };
    if t.is_empty() {
        return 0.0;
    }
    if t.bytes().all(|b| b.is_ascii_digit() || b == b'.') {
        t.parse().unwrap_or(f64::NAN)
    } else {
        f64::NAN
    }
}

static TEAMCITY: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"^(9\.(0*[1-9][0-9]*)\.|[0-9]{2,}\.)").unwrap());

/// `_supportsColor(stream, { streamIsTTY })` as chalk calls it for stdout, with `args` the
/// user's argv (`hasFlag` reads `process.argv`) and `windows_release` `os.release()` when
/// `process.platform` is `win32`. The raw level: below 1 means no color.
pub fn supports_color(
    var: &dyn Fn(&str) -> Option<String>,
    args: &[String],
    stream_is_tty: bool,
    windows_release: Option<&str>,
) -> i32 {
    let has = |name: &str| var(name).is_some();
    let has_flag = |flag: &str| {
        let terminator = args.iter().position(|a| a == "--");
        args.iter()
            .position(|a| a == flag)
            .is_some_and(|p| terminator.is_none_or(|t| p < t))
    };
    let flag_force = if [
        "--no-color",
        "--no-colors",
        "--color=false",
        "--color=never",
    ]
    .iter()
    .any(|f| has_flag(f))
    {
        Some(0.0)
    } else if ["--color", "--colors", "--color=true", "--color=always"]
        .iter()
        .any(|f| has_flag(f))
    {
        Some(1.0)
    } else {
        None
    };
    let env_force = var("FORCE_COLOR").map(|v| match v.as_str() {
        "true" | "" => 1.0,
        "false" => 0.0,
        _ => {
            let n = js_parse_int(&v);
            if n.is_nan() { n } else { n.min(3.0) }
        }
    });
    let force = env_force.or(flag_force);
    if force == Some(0.0) {
        return 0;
    }
    if ["--color=16m", "--color=full", "--color=truecolor"]
        .iter()
        .any(|f| has_flag(f))
    {
        return 3;
    }
    if has_flag("--color=256") {
        return 2;
    }
    if has("TF_BUILD") && has("AGENT_NAME") {
        return 1;
    }
    if !stream_is_tty && force.is_none() {
        return 0;
    }
    // `forceColor || 0`
    let min = force.filter(|f| !f.is_nan()).map_or(0, |f| f as i32);
    let term = var("TERM");
    if term.as_deref() == Some("dumb") {
        return min;
    }
    if let Some(release) = windows_release {
        let parts: Vec<&str> = release.split('.').collect();
        let build = js_number(parts.get(2).copied());
        if js_number(parts.first().copied()) >= 10.0 && build >= 10_586.0 {
            return if build >= 14_931.0 { 3 } else { 2 };
        }
        return 1;
    }
    if has("CI") {
        if ["GITHUB_ACTIONS", "GITEA_ACTIONS", "CIRCLECI"]
            .iter()
            .any(|k| has(k))
        {
            return 3;
        }
        if ["TRAVIS", "APPVEYOR", "GITLAB_CI", "BUILDKITE", "DRONE"]
            .iter()
            .any(|k| has(k))
            || var("CI_NAME").as_deref() == Some("codeship")
        {
            return 1;
        }
        return min;
    }
    if let Some(v) = var("TEAMCITY_VERSION") {
        return i32::from(TEAMCITY.is_match(&v));
    }
    if var("COLORTERM").as_deref() == Some("truecolor") {
        return 3;
    }
    if matches!(
        term.as_deref(),
        Some("xterm-kitty" | "xterm-ghostty" | "wezterm")
    ) {
        return 3;
    }
    if let Some(program) = var("TERM_PROGRAM") {
        let version_var = var("TERM_PROGRAM_VERSION").unwrap_or_default();
        let version = js_parse_int(version_var.split('.').next().unwrap_or(""));
        match program.as_str() {
            "iTerm.app" => return if version >= 3.0 { 3 } else { 2 },
            "Apple_Terminal" => return 2,
            _ => {}
        }
    }
    // The regexes are ASCII and case-insensitive; an unset TERM tests as "undefined".
    let term = term
        .unwrap_or_else(|| "undefined".into())
        .to_ascii_lowercase();
    if term.ends_with("-256") || term.ends_with("-256color") {
        return 2;
    }
    if ["screen", "xterm", "vt100", "vt220", "rxvt"]
        .iter()
        .any(|p| term.starts_with(p))
        || ["color", "ansi", "cygwin", "linux"]
            .iter()
            .any(|p| term.contains(p))
    {
        return 1;
    }
    if has("COLORTERM") {
        return 1;
    }
    min
}

/// Node's `tty.WriteStream.prototype.getColorDepth(env)` (Node 24): 1, 4, 8 or 24 bits.
/// `hasColors()` is a depth of 4 or more. `windows_release` as in [`supports_color`].
pub fn node_color_depth(var: &dyn Fn(&str) -> Option<String>, windows_release: Option<&str>) -> u8 {
    if let Some(force) = var("FORCE_COLOR") {
        return match force.as_str() {
            "" | "1" | "true" => 4,
            "2" => 8,
            "3" => 24,
            _ => 1,
        };
    }
    let set = |k: &str| var(k).is_some_and(|v| !v.is_empty());
    let has = |k: &str| var(k).is_some();
    let term = var("TERM").unwrap_or_default();
    if set("NODE_DISABLE_COLORS") || set("NO_COLOR") || term == "dumb" {
        return 1;
    }
    if let Some(release) = windows_release {
        let parts: Vec<&str> = release.splitn(4, '.').take(3).collect();
        if js_number(parts.first().copied()) >= 10.0 {
            let build = js_number(parts.get(2).copied());
            if build >= 14_931.0 {
                return 24;
            }
            if build >= 10_586.0 {
                return 8;
            }
        }
        return 4;
    }
    if set("TMUX") {
        return 24;
    }
    if has("TF_BUILD") && has("AGENT_NAME") {
        return 4;
    }
    if has("CI") {
        const CI: [(&str, u8); 8] = [
            ("APPVEYOR", 8),
            ("BUILDKITE", 8),
            ("CIRCLECI", 24),
            ("DRONE", 8),
            ("GITEA_ACTIONS", 24),
            ("GITHUB_ACTIONS", 24),
            ("GITLAB_CI", 8),
            ("TRAVIS", 8),
        ];
        if let Some((_, depth)) = CI.iter().find(|(k, _)| has(k)) {
            return *depth;
        }
        return if var("CI_NAME").as_deref() == Some("codeship") {
            8
        } else {
            1
        };
    }
    if let Some(v) = var("TEAMCITY_VERSION") {
        return if TEAMCITY.is_match(&v) { 4 } else { 1 };
    }
    match var("TERM_PROGRAM").as_deref() {
        Some("iTerm.app") => {
            let version = var("TERM_PROGRAM_VERSION").unwrap_or_default();
            let old = version.len() >= 2
                && matches!(version.as_bytes()[0], b'0'..=b'2')
                && version.as_bytes()[1] == b'.';
            return if version.is_empty() || old { 8 } else { 24 };
        }
        Some("HyperTerm" | "MacTerm") => return 24,
        Some("Apple_Terminal") => return 8,
        _ => {}
    }
    if matches!(var("COLORTERM").as_deref(), Some("truecolor" | "24bit")) {
        return 24;
    }
    if !term.is_empty() {
        if term.contains("truecolor") {
            return 24;
        }
        if term.starts_with("xterm-256") {
            return 8;
        }
        let lower = term.to_lowercase();
        match lower.as_str() {
            "mosh" | "rxvt-unicode-24bit" | "terminator" | "xterm-kitty" => return 24,
            "eterm" | "cons25" | "console" | "cygwin" | "dtterm" | "gnome" | "hurd" | "jfbterm"
            | "konsole" | "kterm" | "mlterm" | "putty" | "st" => return 4,
            _ => {}
        }
        if ["ansi", "color", "linux", "direct"]
            .iter()
            .any(|p| lower.contains(p))
            || ["rxvt", "screen", "xterm", "vt100", "vt220"]
                .iter()
                .any(|p| lower.starts_with(p))
            || CON.is_match(&lower)
        {
            return 4;
        }
    }
    if set("COLORTERM") {
        return 4;
    }
    1
}

static CON: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^con[0-9]*x[0-9]").unwrap());
