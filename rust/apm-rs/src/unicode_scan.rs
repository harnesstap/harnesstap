//! `src/services/unicode-scan.ts`: the hidden-Unicode scanner (aligned with OpenAPM's
//! ContentScanner) that gates packing, with its helpers. Pure. The original's two
//! result caches only save work, so they are not ported.

/// `UnicodeScanSeverity`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Severity {
    Critical,
    Warning,
    Info,
}

impl Severity {
    pub fn as_str(self) -> &'static str {
        match self {
            Severity::Critical => "critical",
            Severity::Warning => "warning",
            Severity::Info => "info",
        }
    }
}

/// `UnicodeScanFinding`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnicodeScanFinding {
    pub file: String,
    pub line: usize,
    pub column: usize,
    pub codepoint: String,
    pub severity: Severity,
    pub category: &'static str,
    pub description: &'static str,
}

struct Range {
    start: u32,
    end: u32,
    severity: Severity,
    category: &'static str,
    description: &'static str,
}

#[rustfmt::skip]
const SUSPICIOUS_RANGES: [Range; 35] = [
    Range { start: 0xe0001, end: 0xe007f, severity: Severity::Critical, category: "tag-character", description: "Unicode tag character (invisible ASCII mapping)" },
    Range { start: 0x202a, end: 0x202a, severity: Severity::Critical, category: "bidi-override", description: "Left-to-right embedding (LRE)" },
    Range { start: 0x202b, end: 0x202b, severity: Severity::Critical, category: "bidi-override", description: "Right-to-left embedding (RLE)" },
    Range { start: 0x202c, end: 0x202c, severity: Severity::Critical, category: "bidi-override", description: "Pop directional formatting (PDF)" },
    Range { start: 0x202d, end: 0x202d, severity: Severity::Critical, category: "bidi-override", description: "Left-to-right override (LRO)" },
    Range { start: 0x202e, end: 0x202e, severity: Severity::Critical, category: "bidi-override", description: "Right-to-left override (RLO)" },
    Range { start: 0x2066, end: 0x2066, severity: Severity::Critical, category: "bidi-override", description: "Left-to-right isolate (LRI)" },
    Range { start: 0x2067, end: 0x2067, severity: Severity::Critical, category: "bidi-override", description: "Right-to-left isolate (RLI)" },
    Range { start: 0x2068, end: 0x2068, severity: Severity::Critical, category: "bidi-override", description: "First strong isolate (FSI)" },
    Range { start: 0x2069, end: 0x2069, severity: Severity::Critical, category: "bidi-override", description: "Pop directional isolate (PDI)" },
    Range { start: 0xe0100, end: 0xe01ef, severity: Severity::Critical, category: "variation-selector", description: "Variation selector (SMP): no legitimate use in prompt files" },
    Range { start: 0x200b, end: 0x200b, severity: Severity::Warning, category: "zero-width", description: "Zero-width space" },
    Range { start: 0x200c, end: 0x200c, severity: Severity::Warning, category: "zero-width", description: "Zero-width non-joiner (ZWNJ)" },
    Range { start: 0x200d, end: 0x200d, severity: Severity::Warning, category: "zero-width", description: "Zero-width joiner (ZWJ)" },
    Range { start: 0x2060, end: 0x2060, severity: Severity::Warning, category: "zero-width", description: "Word joiner" },
    Range { start: 0xfe00, end: 0xfe0d, severity: Severity::Warning, category: "variation-selector", description: "Variation selector (CJK typography variant)" },
    Range { start: 0xfe0e, end: 0xfe0e, severity: Severity::Warning, category: "variation-selector", description: "Text presentation selector" },
    Range { start: 0x00ad, end: 0x00ad, severity: Severity::Warning, category: "invisible-formatting", description: "Soft hyphen" },
    Range { start: 0x200e, end: 0x200e, severity: Severity::Warning, category: "bidi-mark", description: "Left-to-right mark (LRM)" },
    Range { start: 0x200f, end: 0x200f, severity: Severity::Warning, category: "bidi-mark", description: "Right-to-left mark (RLM)" },
    Range { start: 0x061c, end: 0x061c, severity: Severity::Warning, category: "bidi-mark", description: "Arabic letter mark (ALM)" },
    Range { start: 0x2061, end: 0x2061, severity: Severity::Warning, category: "invisible-formatting", description: "Function application (invisible operator)" },
    Range { start: 0x2062, end: 0x2062, severity: Severity::Warning, category: "invisible-formatting", description: "Invisible times" },
    Range { start: 0x2063, end: 0x2063, severity: Severity::Warning, category: "invisible-formatting", description: "Invisible separator" },
    Range { start: 0x2064, end: 0x2064, severity: Severity::Warning, category: "invisible-formatting", description: "Invisible plus" },
    Range { start: 0xfff9, end: 0xfff9, severity: Severity::Warning, category: "annotation-marker", description: "Interlinear annotation anchor" },
    Range { start: 0xfffa, end: 0xfffa, severity: Severity::Warning, category: "annotation-marker", description: "Interlinear annotation separator" },
    Range { start: 0xfffb, end: 0xfffb, severity: Severity::Warning, category: "annotation-marker", description: "Interlinear annotation terminator" },
    Range { start: 0x206a, end: 0x206f, severity: Severity::Warning, category: "deprecated-formatting", description: "Deprecated formatting character" },
    Range { start: 0xfe0f, end: 0xfe0f, severity: Severity::Info, category: "variation-selector", description: "Emoji presentation selector" },
    Range { start: 0x00a0, end: 0x00a0, severity: Severity::Info, category: "unusual-whitespace", description: "Non-breaking space" },
    Range { start: 0x2000, end: 0x200a, severity: Severity::Info, category: "unusual-whitespace", description: "Unicode whitespace character" },
    Range { start: 0x205f, end: 0x205f, severity: Severity::Info, category: "unusual-whitespace", description: "Medium mathematical space" },
    Range { start: 0x3000, end: 0x3000, severity: Severity::Info, category: "unusual-whitespace", description: "Ideographic space" },
    Range { start: 0x180e, end: 0x180e, severity: Severity::Info, category: "unusual-whitespace", description: "Mongolian vowel separator" },
];

/// `CHAR_LOOKUP`: a later range wins where two overlap, as the original's map fills.
fn lookup(cp: u32) -> Option<&'static Range> {
    SUSPICIOUS_RANGES
        .iter()
        .rev()
        .find(|r| (r.start..=r.end).contains(&cp))
}

/// The code points `isEmojiChar` accepts (`/\p{Extended_Pictographic}/u` or
/// `/\p{So}/u`) under the CLI's Node (Unicode 17.0), as inclusive ranges.
/// Taken from that runtime by tests/make-unicode-scan-fixtures.mjs: neither the `regex`
/// crate's nor ICU4X's property tables match V8's exactly.
#[rustfmt::skip]
const EMOJI_RANGES: [(u32, u32); 167] = [
    (0xA6, 0xA6), (0xA9, 0xA9), (0xAE, 0xAE), (0xB0, 0xB0), (0x482, 0x482), (0x58D, 0x58E),
    (0x60E, 0x60F), (0x6DE, 0x6DE), (0x6E9, 0x6E9), (0x6FD, 0x6FE), (0x7F6, 0x7F6),
    (0x9FA, 0x9FA), (0xB70, 0xB70), (0xBF3, 0xBF8), (0xBFA, 0xBFA), (0xC7F, 0xC7F),
    (0xD4F, 0xD4F), (0xD79, 0xD79), (0xF01, 0xF03), (0xF13, 0xF13), (0xF15, 0xF17),
    (0xF1A, 0xF1F), (0xF34, 0xF34), (0xF36, 0xF36), (0xF38, 0xF38), (0xFBE, 0xFC5),
    (0xFC7, 0xFCC), (0xFCE, 0xFCF), (0xFD5, 0xFD8), (0x109E, 0x109F), (0x1390, 0x1399),
    (0x166D, 0x166D), (0x1940, 0x1940), (0x19DE, 0x19FF), (0x1B61, 0x1B6A), (0x1B74, 0x1B7C),
    (0x203C, 0x203C), (0x2049, 0x2049), (0x2100, 0x2101), (0x2103, 0x2106), (0x2108, 0x2109),
    (0x2114, 0x2114), (0x2116, 0x2117), (0x211E, 0x2123), (0x2125, 0x2125), (0x2127, 0x2127),
    (0x2129, 0x2129), (0x212E, 0x212E), (0x2139, 0x213B), (0x214A, 0x214A), (0x214C, 0x214D),
    (0x214F, 0x214F), (0x218A, 0x218B), (0x2194, 0x2199), (0x219C, 0x219F), (0x21A1, 0x21A2),
    (0x21A4, 0x21A5), (0x21A7, 0x21AD), (0x21AF, 0x21CD), (0x21D0, 0x21D1), (0x21D3, 0x21D3),
    (0x21D5, 0x21F3), (0x2300, 0x2307), (0x230C, 0x231F), (0x2322, 0x2328), (0x232B, 0x237B),
    (0x237D, 0x239A), (0x23B4, 0x23DB), (0x23E2, 0x2429), (0x2440, 0x244A), (0x249C, 0x24E9),
    (0x2500, 0x25B6), (0x25B8, 0x25C0), (0x25C2, 0x25F7), (0x25FB, 0x25FE), (0x2600, 0x266E),
    (0x2670, 0x2767), (0x2794, 0x27BF), (0x2800, 0x28FF), (0x2934, 0x2935), (0x2B00, 0x2B2F),
    (0x2B45, 0x2B46), (0x2B4D, 0x2B73), (0x2B76, 0x2BFF), (0x2CE5, 0x2CEA), (0x2E50, 0x2E51),
    (0x2E80, 0x2E99), (0x2E9B, 0x2EF3), (0x2F00, 0x2FD5), (0x2FF0, 0x2FFF), (0x3004, 0x3004),
    (0x3012, 0x3013), (0x3020, 0x3020), (0x3030, 0x3030), (0x3036, 0x3037), (0x303D, 0x303F),
    (0x3190, 0x3191), (0x3196, 0x319F), (0x31C0, 0x31E5), (0x31EF, 0x31EF), (0x3200, 0x321E),
    (0x322A, 0x3247), (0x3250, 0x3250), (0x3260, 0x327F), (0x328A, 0x32B0), (0x32C0, 0x33FF),
    (0x4DC0, 0x4DFF), (0xA490, 0xA4C6), (0xA828, 0xA82B), (0xA836, 0xA837), (0xA839, 0xA839),
    (0xAA77, 0xAA79), (0xFBC3, 0xFBD2), (0xFD40, 0xFD4F), (0xFD90, 0xFD91), (0xFDC8, 0xFDCF),
    (0xFDFD, 0xFDFF), (0xFFE4, 0xFFE4), (0xFFE8, 0xFFE8), (0xFFED, 0xFFEE), (0xFFFC, 0xFFFD),
    (0x10137, 0x1013F), (0x10179, 0x10189), (0x1018C, 0x1018E), (0x10190, 0x1019C),
    (0x101A0, 0x101A0), (0x101D0, 0x101FC), (0x10877, 0x10878), (0x10AC8, 0x10AC8),
    (0x10ED1, 0x10ED8), (0x1173F, 0x1173F), (0x11FD5, 0x11FDC), (0x11FE1, 0x11FF1),
    (0x16B3C, 0x16B3F), (0x16B45, 0x16B45), (0x1BC9C, 0x1BC9C), (0x1CC00, 0x1CCEF),
    (0x1CCFA, 0x1CCFC), (0x1CD00, 0x1CEB3), (0x1CEBA, 0x1CED0), (0x1CEE0, 0x1CEEF),
    (0x1CF50, 0x1CFC3), (0x1D000, 0x1D0F5), (0x1D100, 0x1D126), (0x1D129, 0x1D164),
    (0x1D16A, 0x1D16C), (0x1D183, 0x1D184), (0x1D18C, 0x1D1A9), (0x1D1AE, 0x1D1EA),
    (0x1D200, 0x1D241), (0x1D245, 0x1D245), (0x1D300, 0x1D356), (0x1D800, 0x1D9FF),
    (0x1DA37, 0x1DA3A), (0x1DA6D, 0x1DA74), (0x1DA76, 0x1DA83), (0x1DA85, 0x1DA86),
    (0x1E14F, 0x1E14F), (0x1ECAC, 0x1ECAC), (0x1ED2E, 0x1ED2E), (0x1F000, 0x1F0FF),
    (0x1F10D, 0x1F3FA), (0x1F400, 0x1F8CF), (0x1F8D9, 0x1FB92), (0x1FB94, 0x1FBEF),
    (0x1FBFA, 0x1FBFA), (0x1FC00, 0x1FFFD),
];

/// `isEmojiChar` for one code point.
pub fn is_emoji_char(ch: char) -> bool {
    let cp = u32::from(ch);
    let at = EMOJI_RANGES.partition_point(|&(_, end)| end < cp);
    EMOJI_RANGES.get(at).is_some_and(|&(start, _)| start <= cp)
}

/// `zwjInEmojiContext`: an emoji (skin tones and emoji presentation selectors aside)
/// before the joiner and one right after it.
fn zwj_in_emoji_context(chars: &[char], index: usize) -> bool {
    let prev = chars[..index]
        .iter()
        .rev()
        .find(|&&c| !(c == '\u{fe0f}' || ('\u{1f3fb}'..='\u{1f3ff}').contains(&c)));
    let prev_ok = prev.is_some_and(|&c| is_emoji_char(c));
    prev_ok && chars.get(index + 1).is_some_and(|&c| is_emoji_char(c))
}

fn finding(
    file: &str,
    line: usize,
    column: usize,
    codepoint: String,
    severity: Severity,
    category: &'static str,
    description: &'static str,
) -> UnicodeScanFinding {
    UnicodeScanFinding {
        file: file.to_owned(),
        line,
        column,
        codepoint,
        severity,
        category,
        description,
    }
}

/// `scanUnicodeText(content, filename)`. Lines split on `\n`; columns count code points.
pub fn scan_unicode_text(content: &str, filename: &str) -> Vec<UnicodeScanFinding> {
    let mut findings = Vec::new();
    if content.is_ascii() {
        return findings;
    }
    for (line_idx, line_text) in content.split('\n').enumerate() {
        let chars: Vec<char> = line_text.chars().collect();
        for (i, &ch) in chars.iter().enumerate() {
            let (line, column) = (line_idx + 1, i + 1);
            if ch == '\u{feff}' {
                let at_start = line_idx == 0 && i == 0;
                findings.push(if at_start {
                    finding(
                        filename,
                        line,
                        column,
                        "U+FEFF".into(),
                        Severity::Info,
                        "bom",
                        "Byte order mark at start of file",
                    )
                } else {
                    finding(
                        filename,
                        line,
                        column,
                        "U+FEFF".into(),
                        Severity::Warning,
                        "zero-width",
                        "Byte order mark in middle of file (possible hidden content)",
                    )
                });
                continue;
            }
            let cp = u32::from(ch);
            if let Some(entry) = lookup(cp) {
                let (severity, description) = if ch == '\u{200d}' && zwj_in_emoji_context(&chars, i)
                {
                    (Severity::Info, "Zero-width joiner (emoji sequence)")
                } else {
                    (entry.severity, entry.description)
                };
                findings.push(finding(
                    filename,
                    line,
                    column,
                    format!("U+{cp:04X}"),
                    severity,
                    entry.category,
                    description,
                ));
            }
        }
    }
    findings
}

/// `scanUnicodeBuffer(buffer, filename)`: nothing for content with a NUL byte or that
/// is not clean UTF-8 (any U+FFFD after decoding, even a literal one).
pub fn scan_unicode_buffer(buffer: &[u8], filename: &str) -> Vec<UnicodeScanFinding> {
    if buffer.contains(&0) {
        return Vec::new();
    }
    match std::str::from_utf8(buffer) {
        Ok(text) if !text.contains('\u{fffd}') => scan_unicode_text(text, filename),
        _ => Vec::new(),
    }
}

/// `hasCriticalUnicode`.
pub fn has_critical_unicode(findings: &[UnicodeScanFinding]) -> bool {
    findings.iter().any(|f| f.severity == Severity::Critical)
}

/// `summarizeUnicodeFindings`: counts by severity, `[critical, warning, info]`.
pub fn summarize_unicode_findings(findings: &[UnicodeScanFinding]) -> [usize; 3] {
    let count = |s: Severity| findings.iter().filter(|f| f.severity == s).count();
    [
        count(Severity::Critical),
        count(Severity::Warning),
        count(Severity::Info),
    ]
}

/// `formatUnicodeFinding`.
pub fn format_unicode_finding(f: &UnicodeScanFinding) -> String {
    format!(
        "{}:{}:{} {} {}",
        f.file, f.line, f.column, f.codepoint, f.description
    )
}

/// `CriticalUnicodeError`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CriticalUnicodeError {
    pub findings: Vec<UnicodeScanFinding>,
}

impl CriticalUnicodeError {
    pub const NAME: &'static str = "CriticalUnicodeError";

    /// The error's `message`: the first critical finding.
    pub fn message(&self) -> String {
        let first = self
            .findings
            .iter()
            .find(|f| f.severity == Severity::Critical);
        format!(
            "Critical hidden Unicode in {} ({} {}). Re-run with --force to override.",
            first.map_or("content", |f| f.file.as_str()),
            first.map_or("U+????", |f| f.codepoint.as_str()),
            first.map_or("critical character", |f| f.description),
        )
    }
}

impl std::fmt::Display for CriticalUnicodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message())
    }
}

impl std::error::Error for CriticalUnicodeError {}

/// `assertUnicodeAllowed(findings, force)`.
pub fn assert_unicode_allowed(
    findings: &[UnicodeScanFinding],
    force: bool,
) -> Result<(), CriticalUnicodeError> {
    if has_critical_unicode(findings) && !force {
        return Err(CriticalUnicodeError {
            findings: findings.to_vec(),
        });
    }
    Ok(())
}

/// `isStrippableUnicodeFinding`: critical and warning findings.
pub fn is_strippable_unicode_finding(f: &UnicodeScanFinding) -> bool {
    matches!(f.severity, Severity::Critical | Severity::Warning)
}

/// `stripHiddenUnicode(content)`: drops every critical and warning code point and
/// returns the text with the count removed.
pub fn strip_hidden_unicode(content: &str) -> (String, usize) {
    let strip_at: std::collections::HashSet<(usize, usize)> = scan_unicode_text(content, "")
        .iter()
        .filter(|f| is_strippable_unicode_finding(f))
        .map(|f| (f.line, f.column))
        .collect();
    if strip_at.is_empty() {
        return (content.to_owned(), 0);
    }
    let mut removed = 0;
    let lines: Vec<String> = content
        .split('\n')
        .enumerate()
        .map(|(line_idx, line)| {
            line.chars()
                .enumerate()
                .filter(|(i, _)| {
                    let strip = strip_at.contains(&(line_idx + 1, i + 1));
                    removed += usize::from(strip);
                    !strip
                })
                .map(|(_, c)| c)
                .collect()
        })
        .collect();
    (lines.join("\n"), removed)
}
