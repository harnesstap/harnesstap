//! `src/ui/theme.ts` with chalk 5's styling (`applyStyle`, ansi-styles' color models).

use crate::color::supports_color;
use regex::Regex;
use std::sync::LazyLock;

static TRUECOLOR: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"\x1b\[(38|48);2;([0-9]+);([0-9]+);([0-9]+)m").unwrap());
static SGR_ANY: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\x1b\[[0-9]*(;[0-9]*)*m").unwrap());

/// commander's `stripColor`: removes SGR codes.
pub fn strip_color(text: &str) -> String {
    SGR_ANY.replace_all(text, "").into_owned()
}

/// What `theme.ts` reads from the process.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Theme {
    /// `chalk.level`, 0 to 3.
    pub level: u8,
    /// `process.env.NO_COLOR` is set and not empty.
    pub no_color: bool,
    /// `process.stdout.isTTY === true`.
    pub stdout_tty: bool,
    /// `process.stdout.columns` and `rows` (unset off a TTY).
    pub columns: Option<u32>,
    pub rows: Option<u32>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Token {
    Primary,
    Accent,
    Muted,
    Success,
    Warn,
    Danger,
    Badge,
    Heading,
    Label,
    Command,
    Flag,
    Entity,
    Path,
    Info,
    Border,
}

impl Token {
    pub const ALL: [Token; 15] = [
        Token::Primary,
        Token::Accent,
        Token::Muted,
        Token::Success,
        Token::Warn,
        Token::Danger,
        Token::Badge,
        Token::Heading,
        Token::Label,
        Token::Command,
        Token::Flag,
        Token::Entity,
        Token::Path,
        Token::Info,
        Token::Border,
    ];

    /// The key in `theme`.
    pub fn name(self) -> &'static str {
        match self {
            Token::Primary => "primary",
            Token::Accent => "accent",
            Token::Muted => "muted",
            Token::Success => "success",
            Token::Warn => "warn",
            Token::Danger => "danger",
            Token::Badge => "badge",
            Token::Heading => "heading",
            Token::Label => "label",
            Token::Command => "command",
            Token::Flag => "flag",
            Token::Entity => "entity",
            Token::Path => "path",
            Token::Info => "info",
            Token::Border => "border",
        }
    }
}

pub mod icons {
    pub const SUCCESS: &str = "✓";
    pub const WARN: &str = "⚠";
    pub const DANGER: &str = "✗";
    pub const HINT: &str = "→";
    pub const BULLET: &str = "·";
    pub const PROFILE: &str = "◎";
    pub const ADDED: &str = "+";
    pub const REMOVED: &str = "−";
    pub const MODIFIED: &str = "~";
}

/// One chalk style in a chain.
#[derive(Clone, Copy)]
enum Sgr {
    Bold,
    White,
    Fg(u32),
    Bg(u32),
}

const MUTED: u32 = 0x6b7280;

/// ansi-styles' `rgbToAnsi256`.
fn rgb_to_ansi256(rgb: u32) -> u32 {
    let (r, g, b) = ((rgb >> 16) & 0xff, (rgb >> 8) & 0xff, rgb & 0xff);
    // Math.round on positive values
    let round = |x: f64| (x + 0.5).floor() as u32;
    if r == g && g == b {
        if r < 8 {
            return 16;
        }
        if r > 248 {
            return 231;
        }
        return round((f64::from(r) - 8.0) / 247.0 * 24.0) + 232;
    }
    let c = |v: u32| round(f64::from(v) / 255.0 * 5.0);
    16 + 36 * c(r) + 6 * c(g) + c(b)
}

/// ansi-styles' `ansi256ToAnsi`.
fn ansi256_to_ansi(code: u32) -> u32 {
    if code < 8 {
        return 30 + code;
    }
    if code < 16 {
        return 90 + (code - 8);
    }
    let (r, g, b) = if code >= 232 {
        let v = (f64::from(code - 232) * 10.0 + 8.0) / 255.0;
        (v, v, v)
    } else {
        let code = code - 16;
        let rem = code % 36;
        (
            f64::from(code / 36) / 5.0,
            f64::from(rem / 6) / 5.0,
            f64::from(rem % 6) / 5.0,
        )
    };
    let value = r.max(g).max(b) * 2.0;
    if value == 0.0 {
        return 30;
    }
    let round = |x: f64| (x + 0.5).floor() as u32;
    let result = 30 + ((round(b) << 2) | (round(g) << 1) | round(r));
    if value == 2.0 { result + 60 } else { result }
}

impl Sgr {
    fn codes(self, level: u8) -> (String, &'static str) {
        let color = |rgb: u32, offset: u32| match level {
            3 => format!(
                "\x1b[{};2;{};{};{}m",
                38 + offset,
                (rgb >> 16) & 0xff,
                (rgb >> 8) & 0xff,
                rgb & 0xff
            ),
            2 => format!("\x1b[{};5;{}m", 38 + offset, rgb_to_ansi256(rgb)),
            _ => format!("\x1b[{}m", ansi256_to_ansi(rgb_to_ansi256(rgb)) + offset),
        };
        match self {
            Sgr::Bold => ("\x1b[1m".into(), "\x1b[22m"),
            Sgr::White => ("\x1b[37m".into(), "\x1b[39m"),
            Sgr::Fg(rgb) => (color(rgb, 0), "\x1b[39m"),
            Sgr::Bg(rgb) => (color(rgb, 10), "\x1b[49m"),
        }
    }
}

/// Box drawing (cli-table3's defaults) or the ASCII set from `getTableChars`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TableChars {
    pub top: &'static str,
    pub top_mid: &'static str,
    pub top_left: &'static str,
    pub top_right: &'static str,
    pub bottom: &'static str,
    pub bottom_mid: &'static str,
    pub bottom_left: &'static str,
    pub bottom_right: &'static str,
    pub left: &'static str,
    pub left_mid: &'static str,
    pub mid: &'static str,
    pub mid_mid: &'static str,
    pub right: &'static str,
    pub right_mid: &'static str,
    pub middle: &'static str,
}

pub const BOX_CHARS: TableChars = TableChars {
    top: "─",
    top_mid: "┬",
    top_left: "┌",
    top_right: "┐",
    bottom: "─",
    bottom_mid: "┴",
    bottom_left: "└",
    bottom_right: "┘",
    left: "│",
    left_mid: "├",
    mid: "─",
    mid_mid: "┼",
    right: "│",
    right_mid: "┤",
    middle: "│",
};

pub const ASCII_CHARS: TableChars = TableChars {
    top: "-",
    top_mid: "+",
    top_left: "+",
    top_right: "+",
    bottom: "-",
    bottom_mid: "+",
    bottom_left: "+",
    bottom_right: "+",
    left: "|",
    left_mid: "+",
    mid: "-",
    mid_mid: "+",
    right: "|",
    right_mid: "+",
    middle: "|",
};

impl Theme {
    /// chalk's stdout level and `NO_COLOR`, from the environment, the user's argv, stdout's
    /// TTY and `os.release()` on Windows. `columns` and `rows` stay unset.
    pub fn detect(
        var: &dyn Fn(&str) -> Option<String>,
        args: &[String],
        stdout_tty: bool,
        windows_release: Option<&str>,
    ) -> Theme {
        Theme {
            level: supports_color(var, args, stdout_tty, windows_release).clamp(0, 3) as u8,
            no_color: var("NO_COLOR").is_some_and(|v| !v.is_empty()),
            stdout_tty,
            columns: None,
            rows: None,
        }
    }

    /// `disableColor()`.
    pub fn disable_color(&mut self) {
        self.no_color = true;
        self.level = 0;
    }

    /// `colorEnabled()`.
    pub fn color_enabled(&self) -> bool {
        !self.no_color && self.level > 0
    }

    /// chalk's `applyStyle` for a chain of styles, outermost first.
    fn chalk(&self, chain: &[Sgr], value: &str) -> String {
        if self.level == 0 || value.is_empty() {
            return value.to_string();
        }
        let codes: Vec<(String, &str)> = chain.iter().map(|s| s.codes(self.level)).collect();
        let open_all: String = codes.iter().map(|(o, _)| o.as_str()).collect();
        let close_all: String = codes.iter().rev().map(|(_, c)| *c).collect();
        let mut s = value.to_string();
        if s.contains('\x1b') {
            for (open, close) in codes.iter().rev() {
                s = s.replace(close, &format!("{close}{open}"));
            }
        }
        if s.contains('\n') {
            let mut out = String::new();
            let mut lines = s.split('\n').peekable();
            while let Some(line) = lines.next() {
                if lines.peek().is_none() {
                    out.push_str(line);
                    break;
                }
                match line.strip_suffix('\r') {
                    Some(l) => out.push_str(&format!("{l}{close_all}\r\n{open_all}")),
                    None => out.push_str(&format!("{line}{close_all}\n{open_all}")),
                }
            }
            s = out;
        }
        format!("{open_all}{s}{close_all}")
    }

    fn themed(&self, chain: &[Sgr], value: &str) -> String {
        if self.color_enabled() {
            self.chalk(chain, value)
        } else {
            value.to_string()
        }
    }

    /// `theme[token](value)`.
    pub fn style(&self, token: Token, value: &str) -> String {
        use Sgr::*;
        match token {
            Token::Primary => self.themed(&[Bold], value),
            Token::Accent | Token::Flag => self.themed(&[Fg(0x3b82f6)], value),
            Token::Muted | Token::Label | Token::Info => self.themed(&[Fg(MUTED)], value),
            Token::Success | Token::Command => self.themed(&[Fg(0x14b8a6)], value),
            Token::Warn | Token::Entity => self.themed(&[Fg(0xe6b84d)], value),
            Token::Danger => self.themed(&[Fg(0xef4444)], value),
            Token::Badge if self.color_enabled() => {
                self.chalk(&[Bg(0x2563eb), White, Bold], &format!(" {value} "))
            }
            Token::Badge => value.to_string(),
            Token::Heading => self.themed(&[Bold, Fg(0x3b82f6)], value),
            Token::Path => self.themed(&[Fg(0x8b5cf6)], value),
            Token::Border => self.themed(&[Fg(0x374151)], value),
        }
    }

    /// `styleResourceType` (`theme.resourceType`).
    pub fn style_resource_type(&self, value: &str) -> String {
        let rgb = match value {
            "instruction" => 0x60a5fa,
            "skill" => 0x34d399,
            "rule" => 0xfbbf24,
            "mcp_server" => 0xa78bfa,
            "permission" => 0xf87171,
            "hook" => 0xfb923c,
            "agent" => 0xc084fc,
            "command" => 0x2dd4bf,
            "env_var" => 0x94a3b8,
            "model_config" => 0xe879f9,
            _ => MUTED,
        };
        self.themed(&[Sgr::Fg(rgb)], value)
    }

    /// Text this theme styled at level 3 (truecolor), as it styles it at its own level:
    /// each truecolor code becomes the level's code, and with colors off every SGR code
    /// goes (commander's `stripColor`). Holds for text whose plain parts have no SGR code
    /// and no `badge` (whose padding exists only in color).
    pub fn recolor(&self, truecolor: &str) -> String {
        if !self.color_enabled() {
            return strip_color(truecolor);
        }
        if self.level == 3 {
            return truecolor.to_string();
        }
        TRUECOLOR
            .replace_all(truecolor, |c: &regex::Captures<'_>| {
                let channel = |i: usize| c[i].parse::<u32>().unwrap_or(0) & 0xff;
                let rgb = (channel(2) << 16) | (channel(3) << 8) | channel(4);
                let sgr = if &c[1] == "38" {
                    Sgr::Fg(rgb)
                } else {
                    Sgr::Bg(rgb)
                };
                sgr.codes(self.level).0
            })
            .into_owned()
    }

    /// `getTableChars()`.
    pub fn table_chars(&self) -> &'static TableChars {
        if self.stdout_tty && !self.no_color {
            &BOX_CHARS
        } else {
            &ASCII_CHARS
        }
    }

    /// `terminalColumns()`.
    pub fn terminal_columns(&self) -> u32 {
        self.columns.unwrap_or(80)
    }

    /// `terminalRows()`.
    pub fn terminal_rows(&self) -> u32 {
        self.rows.unwrap_or(24)
    }
}
