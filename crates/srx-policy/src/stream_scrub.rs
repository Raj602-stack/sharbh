//! Streaming secret scrubber and two-state token redactor (`K-INV-12`).

use crate::{LinearSecretMatcher, ScrubStatus, SecretMatcher};
use srx_proto::is_invisible_or_control;
use zeroize::Zeroizing;

const OVERLAP_BYTES: usize = 256;
const PREFIX_HOLDBACK_BYTES: usize = 64;
const MAX_REDACT_DISCARD_BYTES: usize = 8 * 1024;
const REDACTION_TOKEN: &str = "[REDACTED:SRX]";

const TOKEN_PREFIXES: &[&str] = &[
    "AKIA",
    "ASIA",
    "hf_",
    "srx_gw_",
    "srx_hub_",
    "srx_zen_",
    "srx_go_",
    "ghp_",
    "gho_",
    "ghs_",
    "ghu_",
    "ghr_",
    "github_pat_",
    "sk-ant-",
    "sk-proj-",
    "sk-",
    "xoxb-",
    "xoxp-",
    "xoxa-",
    "xoxs-",
    "xoxr-",
    "AIzaSy",
    "glpat-",
    "pypi-AgEI",
    "whsec_",
    "sk_live_",
    "rk_live_",
    "SRX-PQC-SK1:",
    "SRX-PQC-WRAP1:",
    "SRX-RK1-",
    "eyJ",
];

const BEARER_PREFIXES: &[&str] = &["Bearer ", "bearer ", "BEARER "];
const PEM_BEGIN_PREFIX: &str = "-----BEGIN ";
const PEM_END_PREFIX: &str = "-----END ";

/// Scans and redacts plaintext, URL, hex, base64, and JSON-unicode secrets across chunk splits.
pub struct StreamingSecretScrubber {
    matcher: LinearSecretMatcher,
    tail: Zeroizing<Vec<u8>>,
}

impl Default for StreamingSecretScrubber {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingSecretScrubber {
    /// Creates a new streaming secret scrubber with an empty overlap window.
    pub fn new() -> Self {
        Self {
            matcher: LinearSecretMatcher::new(),
            tail: Zeroizing::new(Vec::new()),
        }
    }

    /// Scans one byte chunk combined with the trailing window from the previous chunk.
    pub fn push_chunk(&mut self, chunk: &[u8]) -> ScrubStatus {
        let mut combined = Zeroizing::new(Vec::with_capacity(self.tail.len() + chunk.len()));
        combined.extend_from_slice(&self.tail);
        combined.extend_from_slice(chunk);

        let mut total_matches = 0u32;
        if let ScrubStatus::SecretFound { match_count } = self.matcher.scan(&combined) {
            total_matches = total_matches.saturating_add(match_count);
        }

        let text = String::from_utf8_lossy(&combined);
        for decoded in decode_variants(&text) {
            if let ScrubStatus::SecretFound { match_count } = self.matcher.scan(decoded.as_bytes())
            {
                total_matches = total_matches.saturating_add(match_count);
            }
        }

        let keep = combined.len().min(OVERLAP_BYTES);
        self.tail.clear();
        self.tail
            .extend_from_slice(&combined[combined.len() - keep..]);

        if total_matches > 0 {
            ScrubStatus::SecretFound {
                match_count: total_matches,
            }
        } else {
            ScrubStatus::Clean
        }
    }

    /// Redacts plaintext matches from a UTF-8 string.
    pub fn redact(&self, input: &str) -> (String, u32) {
        self.matcher.redact(input)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum RedactMode {
    PassThrough,
    Token {
        discarded: usize,
        require_dot: bool,
        saw_dot: bool,
    },
    BearerHeader {
        saw_token_byte: bool,
        discarded: usize,
    },
    PemBody {
        discarded: usize,
        saw_end_marker: bool,
    },
}

/// Two-state `O(1)` streaming token redactor for live LLM and tool output (`K-INV-12`).
///
/// Safe text flushes immediately while holding back at most `64` trailing bytes that could start
/// a secret prefix. Once a secret prefix matches, this automaton emits `[REDACTED:SRX]` once and
/// discards bytes until the terminator without flushing raw secret tails on overflow.
pub struct StreamingTokenRedactor {
    mode: RedactMode,
    pending: Zeroizing<String>,
    prev_byte: Option<u8>,
    redactions: u32,
}

impl Default for StreamingTokenRedactor {
    fn default() -> Self {
        Self::new()
    }
}

impl StreamingTokenRedactor {
    /// Creates a new two-state streaming token redactor in `PassThrough` mode.
    pub fn new() -> Self {
        Self {
            mode: RedactMode::PassThrough,
            pending: Zeroizing::new(String::new()),
            prev_byte: None,
            redactions: 0,
        }
    }

    /// Returns total redactions emitted so far.
    pub fn redaction_count(&self) -> u32 {
        self.redactions
    }

    /// Processes one UTF-8 delta chunk and returns the scrubbed prefix safe to emit now.
    pub fn push_str(&mut self, chunk: &str) -> String {
        if chunk.is_empty() {
            return String::new();
        }
        self.pending.push_str(chunk);
        self.drain(false)
    }

    /// Flushes remaining safe bytes at end-of-stream and resets internal buffers.
    pub fn finish(&mut self) -> String {
        let out = self.drain(true);
        self.pending.clear();
        self.mode = RedactMode::PassThrough;
        self.prev_byte = None;
        out
    }

    fn drain(&mut self, eof: bool) -> String {
        let mut out = String::new();
        let buf = std::mem::take(&mut *self.pending);
        let bytes = buf.as_bytes();
        let mut pos = 0usize;

        while pos < bytes.len() {
            match self.mode {
                RedactMode::PassThrough => {
                    let prev = if pos == 0 {
                        self.prev_byte
                    } else {
                        Some(bytes[pos - 1])
                    };
                    if let Some((prefix, kind)) = match_secret_prefix(&bytes[pos..], prev) {
                        pos += prefix.len();
                        self.redactions = self.redactions.saturating_add(1);
                        out.push_str(REDACTION_TOKEN);
                        self.mode = kind;
                        self.prev_byte = bytes.get(pos.saturating_sub(1)).copied();
                        continue;
                    }
                    if !eof && could_be_secret_prefix(&bytes[pos..], prev) {
                        let hold = bytes.len() - pos;
                        if hold <= PREFIX_HOLDBACK_BYTES {
                            break;
                        }
                    }
                    let ch_len = utf8_char_len_at(bytes, pos);
                    let next = (pos + ch_len).min(bytes.len());
                    if let Ok(seg) = std::str::from_utf8(&bytes[pos..next]) {
                        out.push_str(seg);
                    }
                    self.prev_byte = bytes.get(next.saturating_sub(1)).copied();
                    pos = next;
                }
                RedactMode::Token {
                    mut discarded,
                    require_dot,
                    mut saw_dot,
                } => {
                    let b = bytes[pos];
                    if is_token_byte(b) {
                        if b == b'.' {
                            saw_dot = true;
                        }
                        discarded = discarded.saturating_add(1);
                        pos += 1;
                        let _ = discarded.min(MAX_REDACT_DISCARD_BYTES);
                        self.mode = RedactMode::Token {
                            discarded,
                            require_dot,
                            saw_dot,
                        };
                        self.prev_byte = Some(b);
                    } else {
                        let _ = require_dot;
                        let _ = saw_dot;
                        self.mode = RedactMode::PassThrough;
                    }
                }
                RedactMode::BearerHeader {
                    mut saw_token_byte,
                    mut discarded,
                } => {
                    let b = bytes[pos];
                    if !saw_token_byte && matches!(b, b' ' | b'\t') {
                        pos += 1;
                        discarded = discarded.saturating_add(1);
                        self.mode = RedactMode::BearerHeader {
                            saw_token_byte,
                            discarded,
                        };
                        self.prev_byte = Some(b);
                    } else if is_token_byte(b) {
                        saw_token_byte = true;
                        pos += 1;
                        discarded = discarded.saturating_add(1);
                        let _ = discarded.min(MAX_REDACT_DISCARD_BYTES);
                        self.mode = RedactMode::BearerHeader {
                            saw_token_byte,
                            discarded,
                        };
                        self.prev_byte = Some(b);
                    } else {
                        self.mode = RedactMode::PassThrough;
                    }
                }
                RedactMode::PemBody {
                    mut discarded,
                    saw_end_marker,
                } => {
                    let rest = &bytes[pos..];
                    if !saw_end_marker {
                        if let Some(rel) = find_subslice(rest, PEM_END_PREFIX.as_bytes()) {
                            let step = rel + PEM_END_PREFIX.len();
                            pos += step;
                            discarded = discarded.saturating_add(step);
                            self.mode = RedactMode::PemBody {
                                discarded,
                                saw_end_marker: true,
                            };
                            self.prev_byte = bytes.get(pos.saturating_sub(1)).copied();
                        } else if !eof && rest.len() > PEM_END_PREFIX.len() {
                            let drop_len = rest.len() - PEM_END_PREFIX.len();
                            pos += drop_len;
                            discarded = discarded.saturating_add(drop_len);
                            let _ = discarded.min(MAX_REDACT_DISCARD_BYTES);
                            self.mode = RedactMode::PemBody {
                                discarded,
                                saw_end_marker: false,
                            };
                            self.prev_byte = bytes.get(pos.saturating_sub(1)).copied();
                            break;
                        } else if eof {
                            pos = bytes.len();
                            self.mode = RedactMode::PassThrough;
                        } else {
                            break;
                        }
                    } else if let Some(rel) = find_subslice(rest, b"-----") {
                        let step = rel + 5;
                        pos += step;
                        self.prev_byte = bytes.get(pos.saturating_sub(1)).copied();
                        self.mode = RedactMode::PassThrough;
                    } else if !eof && rest.len() > 5 {
                        let drop_len = rest.len() - 5;
                        pos += drop_len;
                        discarded = discarded.saturating_add(drop_len);
                        let _ = discarded.min(MAX_REDACT_DISCARD_BYTES);
                        self.mode = RedactMode::PemBody {
                            discarded,
                            saw_end_marker: true,
                        };
                        self.prev_byte = bytes.get(pos.saturating_sub(1)).copied();
                        break;
                    } else if eof {
                        pos = bytes.len();
                        self.mode = RedactMode::PassThrough;
                    } else {
                        break;
                    }
                }
            }
        }

        if pos < bytes.len() && !eof {
            let rem = String::from_utf8_lossy(&bytes[pos..]).into_owned();
            *self.pending = rem;
        }
        out
    }
}

fn match_secret_prefix(slice: &[u8], prev: Option<u8>) -> Option<(&'static str, RedactMode)> {
    if slice.starts_with(PEM_BEGIN_PREFIX.as_bytes()) {
        return Some((
            PEM_BEGIN_PREFIX,
            RedactMode::PemBody {
                discarded: 0,
                saw_end_marker: false,
            },
        ));
    }
    for prefix in BEARER_PREFIXES {
        let pb = prefix.as_bytes();
        if slice.starts_with(pb) && has_left_boundary(prev, pb) {
            return Some((
                prefix,
                RedactMode::BearerHeader {
                    saw_token_byte: false,
                    discarded: 0,
                },
            ));
        }
    }
    for prefix in TOKEN_PREFIXES {
        let pb = prefix.as_bytes();
        if slice.starts_with(pb) && has_left_boundary(prev, pb) {
            let is_jwt = *prefix == "eyJ";
            if is_jwt {
                let after = &slice[pb.len()..];
                if after.is_empty() || !is_token_byte(after[0]) {
                    continue;
                }
            }
            return Some((
                prefix,
                RedactMode::Token {
                    discarded: 0,
                    require_dot: is_jwt,
                    saw_dot: false,
                },
            ));
        }
    }
    None
}

fn could_be_secret_prefix(slice: &[u8], prev: Option<u8>) -> bool {
    if slice.is_empty() {
        return false;
    }
    if PEM_BEGIN_PREFIX.as_bytes().starts_with(slice) {
        return true;
    }
    for prefix in BEARER_PREFIXES {
        let pb = prefix.as_bytes();
        if pb.starts_with(slice) && has_left_boundary(prev, pb) {
            return true;
        }
    }
    for prefix in TOKEN_PREFIXES {
        let pb = prefix.as_bytes();
        if pb.starts_with(slice) && has_left_boundary(prev, pb) {
            return true;
        }
    }
    false
}

fn has_left_boundary(prev: Option<u8>, matched: &[u8]) -> bool {
    let Some(prev) = prev else {
        return true;
    };
    if matched == b"hf_" {
        return !prev.is_ascii_alphanumeric() && prev != b'_';
    }
    match matched.first() {
        Some(first) if first.is_ascii_alphanumeric() => !prev.is_ascii_alphanumeric(),
        _ => true,
    }
}

fn is_token_byte(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.' | b'/' | b'+' | b'=')
}

fn utf8_char_len_at(bytes: &[u8], pos: usize) -> usize {
    let b = bytes[pos];
    if b < 0x80 {
        1
    } else if b & 0xE0 == 0xC0 {
        2
    } else if b & 0xF0 == 0xE0 {
        3
    } else if b & 0xF8 == 0xF0 {
        4
    } else {
        1
    }
}

fn find_subslice(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

fn strip_ansi_and_invisible(input: &str) -> Zeroizing<String> {
    let mut out = Zeroizing::new(String::with_capacity(input.len()));
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c == '\x1b' {
            match chars.peek().copied() {
                Some('[') => {
                    let _ = chars.next();
                    for nc in chars.by_ref() {
                        if ('@'..='~').contains(&nc) {
                            break;
                        }
                    }
                }
                Some(']' | 'P' | '_' | '^' | 'X') => {
                    let _ = chars.next();
                    let mut prev_esc = false;
                    for nc in chars.by_ref() {
                        if nc == '\x07' || (prev_esc && nc == '\\') {
                            break;
                        }
                        prev_esc = nc == '\x1b';
                    }
                }
                _ => {}
            }
            continue;
        }
        if is_invisible_or_control(c) {
            continue;
        }
        out.push(c);
    }
    out
}

fn decode_variants(input: &str) -> Vec<Zeroizing<String>> {
    let mut out = Vec::new();
    if input
        .chars()
        .any(|c| c == '\x1b' || is_invisible_or_control(c))
    {
        out.push(strip_ansi_and_invisible(input));
    }
    if input.contains('%') {
        let first = Zeroizing::new(decode_url_percent(input));
        if first.contains('%') && first.as_str() != input {
            let second = Zeroizing::new(decode_url_percent(&first));
            out.push(second);
        }
        out.push(first);
    }
    if input.contains("\\u00") {
        out.push(Zeroizing::new(decode_json_unicode(input)));
    }
    if let Some(hex_decoded) = try_decode_hex_runs(input) {
        out.push(Zeroizing::new(hex_decoded));
    }
    for b64 in try_decode_base64_tokens(input) {
        out.push(Zeroizing::new(b64));
    }
    out
}

fn decode_url_percent(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && i + 2 < bytes.len()
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2]))
        {
            out.push((hi << 4) | lo);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn decode_json_unicode(input: &str) -> String {
    let bytes = input.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if i + 5 < bytes.len()
            && &bytes[i..i + 4] == b"\\u00"
            && let (Some(hi), Some(lo)) = (hex_val(bytes[i + 4]), hex_val(bytes[i + 5]))
        {
            out.push((hi << 4) | lo);
            i += 6;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn try_decode_hex_runs(input: &str) -> Option<String> {
    let mut found = false;
    let mut out = Vec::new();
    for token in input.split(|c: char| !c.is_ascii_hexdigit()) {
        if token.len() >= 16 && token.len() % 2 == 0 {
            let mut buf = Vec::with_capacity(token.len() / 2);
            let b = token.as_bytes();
            let mut i = 0;
            while i + 1 < b.len() {
                if let (Some(hi), Some(lo)) = (hex_val(b[i]), hex_val(b[i + 1])) {
                    buf.push((hi << 4) | lo);
                }
                i += 2;
            }
            if let Ok(s) = std::str::from_utf8(&buf) {
                found = true;
                out.push(s.to_owned());
            }
        }
    }
    if found { Some(out.join(" ")) } else { None }
}

fn try_decode_base64_tokens(input: &str) -> Vec<String> {
    let mut results = Vec::new();
    for token in input
        .split(|c: char| !(c.is_ascii_alphanumeric() || matches!(c, '+' | '/' | '-' | '_' | '=')))
    {
        if token.len() >= 16
            && let Some(decoded) = decode_base64(token)
            && let Ok(text) = String::from_utf8(decoded)
        {
            results.push(text);
        }
    }
    results
}

fn decode_base64(input: &str) -> Option<Vec<u8>> {
    let clean = input.trim_end_matches('=');
    if clean.len() % 4 == 1 {
        return None;
    }
    let mut buf = 0u32;
    let mut bits = 0u8;
    let mut out = Vec::with_capacity(clean.len() * 3 / 4);
    for byte in clean.bytes() {
        let val = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        };
        buf = (buf << 6) | u32::from(val);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buf >> bits) as u8);
        }
    }
    Some(out)
}

const fn hex_val(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}
