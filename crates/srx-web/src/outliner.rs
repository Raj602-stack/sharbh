//! Zero-storage SSR Outliner views and sandboxed asset guards (`FF-185`, `design/outliner.md` Wave 3).
//!
//! All SSR routes render strictly `0 B JS` HTML obeying `DOCUMENT_CSP` (`script-src 'none'`),
//! zero browser storage APIs or service workers, and HTML-escape every untrusted string.

use crate::error::WebError;
use srx_kit::NeighborTreeModel;
use srx_proto::{GraphBacklinksResp, GraphPageListResp, GraphQueryResp, GraphStatusResp};

/// Maximum input bytes permitted for sandboxed Outliner asset serving (`10 MiB`).
pub const MAX_WEB_OUTLINER_ASSET_BYTES: usize = 10 * 1024 * 1024;
/// Maximum vault note file size read for SSR/form outliner routes (`600 KiB`).
pub const MAX_WEB_OUTLINER_FILE_BYTES: u64 = 600 * 1024;

/// Read-only `[outliner]` settings loaded from `<vault_root>/.srx/logseq.toml`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WebVaultSettings {
    pub pages_dir: String,
    pub journals_dir: String,
    pub preferred_format: String,
    pub preferred_workflow_later: bool,
    pub favorites: Vec<String>,
    pub default_home: Option<String>,
}

impl Default for WebVaultSettings {
    fn default() -> Self {
        Self {
            pages_dir: "pages".to_owned(),
            journals_dir: "journals".to_owned(),
            preferred_format: "markdown".to_owned(),
            preferred_workflow_later: false,
            favorites: Vec::new(),
            default_home: None,
        }
    }
}

fn sanitize_web_page_name(raw: &str) -> Option<String> {
    if raw.chars().any(srx_proto::is_invisible_or_control) {
        return None;
    }
    let trimmed = raw.trim().trim_matches('"').trim_matches('\'');
    if trimmed.is_empty()
        || trimmed.chars().count() > 128
        || trimmed.starts_with('-')
        || trimmed.contains("..")
        || trimmed.contains('\\')
        || trimmed.starts_with('/')
        || trimmed.ends_with('/')
        || trimmed.contains('"')
        || trimmed.contains('#')
        || trimmed.contains("[[")
        || trimmed.contains("]]")
        || trimmed.contains("][")
        || trimmed.contains('`')
    {
        return None;
    }
    Some(trimmed.to_owned())
}

fn parse_web_toml_string_array(raw: &str) -> Vec<String> {
    let Some(inner) = raw
        .trim()
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
    else {
        return Vec::new();
    };
    let mut out = Vec::new();
    for item in inner.split(',') {
        if let Some(clean) = sanitize_web_page_name(item)
            && !out.iter().any(|existing: &String| existing == &clean)
        {
            out.push(clean);
            if out.len() >= 64 {
                break;
            }
        }
    }
    out
}

/// Safely reads `<vault_root>/.srx/logseq.toml` (`<= 64 KiB`, non-symlink) with zero panics.
pub fn read_web_vault_settings(vault_root: &std::path::Path) -> WebVaultSettings {
    let mut settings = WebVaultSettings::default();
    let overlay_path = vault_root.join(".srx").join("logseq.toml");
    let Ok(bytes) = srx_sys::read_regular_file_capped(&overlay_path, 64 * 1024, "outliner config")
    else {
        return settings;
    };
    let Ok(text) = String::from_utf8(bytes) else {
        return settings;
    };
    let mut in_outliner = false;
    for raw in text.lines() {
        let line = raw.split('#').next().unwrap_or("").trim();
        if line.starts_with('[') {
            in_outliner = line == "[outliner]";
            continue;
        }
        if !in_outliner {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim();
        if key == "favorites" {
            settings.favorites = parse_web_toml_string_array(v);
            continue;
        }
        let val = v.trim().trim_matches('"').trim_matches('\'');
        if val.is_empty()
            || val.contains("..")
            || val.contains('\\')
            || val.chars().any(srx_proto::is_invisible_or_control)
        {
            continue;
        }
        match key {
            "pages_directory" => {
                let seg = val.trim_matches('/');
                if is_valid_web_dir_segment(seg) {
                    settings.pages_dir = seg.to_owned();
                }
            }
            "journals_directory" => {
                let seg = val.trim_matches('/');
                if is_valid_web_dir_segment(seg) {
                    settings.journals_dir = seg.to_owned();
                }
            }
            "preferred_format" => {
                let lower = val.to_ascii_lowercase();
                if matches!(lower.as_str(), "markdown" | "org") {
                    settings.preferred_format = lower;
                }
            }
            "preferred_workflow" => {
                let wf = val.to_ascii_lowercase();
                settings.preferred_workflow_later = matches!(wf.as_str(), "now" | "later");
            }
            "default_home" => settings.default_home = sanitize_web_page_name(val),
            _ => {}
        }
    }
    if settings
        .pages_dir
        .eq_ignore_ascii_case(&settings.journals_dir)
    {
        settings.pages_dir = "pages".to_owned();
        settings.journals_dir = "journals".to_owned();
    }
    settings
}

/// Toggles `slug` inside `<vault_root>/.srx/logseq.toml` `[outliner].favorites` atomically.
///
/// Refuses symlinks on `.srx` and `logseq.toml`, preserves all other keys, and caps at 64 entries.
pub fn toggle_web_vault_favorite(vault_root: &std::path::Path, slug: &str) -> Result<bool, String> {
    let Some(clean_slug) = sanitize_web_page_name(slug) else {
        return Err("invalid favorite page name".to_owned());
    };
    let srx_dir = vault_root.join(".srx");
    match std::fs::symlink_metadata(&srx_dir) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
                return Err("refusing non-directory or symlink .srx path".to_owned());
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            std::fs::create_dir(&srx_dir).map_err(|err| format!("create .srx failed: {err}"))?;
        }
        Err(e) => return Err(format!("stat .srx failed: {e}")),
    }
    let cfg_path = srx_dir.join("logseq.toml");
    let existing = match std::fs::symlink_metadata(&cfg_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err("refusing non-regular or symlink .srx/logseq.toml".to_owned());
            }
            let bytes = srx_sys::read_regular_file_capped(&cfg_path, 64 * 1024, "outliner config")
                .map_err(|e| format!("read logseq.toml failed: {e}"))?;
            String::from_utf8(bytes).map_err(|e| format!("invalid utf-8 in logseq.toml: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("stat logseq.toml failed: {e}")),
    };

    let mut next_favs = read_web_vault_settings(vault_root).favorites;
    let added = if let Some(pos) = next_favs
        .iter()
        .position(|f| f.eq_ignore_ascii_case(&clean_slug))
    {
        next_favs.remove(pos);
        false
    } else {
        if next_favs.len() >= 64 {
            return Err("favorites limit (64) reached".to_owned());
        }
        next_favs.push(clean_slug);
        true
    };

    let fav_line = format!(
        "favorites = [{}]",
        next_favs
            .iter()
            .map(|f| {
                let escaped = f.replace('\\', "\\\\").replace('"', "\\\"");
                format!("\"{escaped}\"")
            })
            .collect::<Vec<_>>()
            .join(", ")
    );
    let mut out_lines: Vec<String> = Vec::new();
    let mut seen_outliner = false;
    let mut in_outliner = false;
    let mut replaced = false;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') && trimmed.ends_with(']') {
            if in_outliner && !replaced {
                out_lines.push(fav_line.clone());
                replaced = true;
            }
            in_outliner = trimmed == "[outliner]";
            if in_outliner {
                seen_outliner = true;
            }
            out_lines.push(line.to_owned());
            continue;
        }
        if in_outliner {
            let key = line
                .split('#')
                .next()
                .unwrap_or("")
                .split_once('=')
                .map(|(k, _)| k.trim());
            if key == Some("favorites") {
                if !replaced {
                    out_lines.push(fav_line.clone());
                    replaced = true;
                }
                continue;
            }
        }
        out_lines.push(line.to_owned());
    }
    if in_outliner && !replaced {
        out_lines.push(fav_line.clone());
    }
    if !seen_outliner {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(String::is_empty) {
            out_lines.push(String::new());
        }
        out_lines.push("[outliner]".to_owned());
        out_lines.push(fav_line);
    }
    let mut rendered = out_lines.join("\n");
    rendered.push('\n');

    use srx_sys::OsFs;
    let root = srx_sys::ensure_clean_dir(&srx_dir, "srx-config-dir")
        .map_err(|e| format!("prepare .srx failed: {e}"))?;
    let file_name = cfg_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "invalid logseq.toml file name".to_owned())?;
    srx_sys::NativeFs
        .write_atomic_under(&root, file_name, rendered.as_bytes())
        .map_err(|e| format!("write logseq.toml failed: {e}"))?;
    Ok(added)
}

/// Partial update patch for `<vault_root>/.srx/logseq.toml` `[outliner]`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct WebVaultSettingsPatch {
    pub preferred_format: Option<String>,
    pub preferred_workflow: Option<String>,
    pub default_home: Option<Option<String>>,
    pub pages_dir: Option<String>,
    pub journals_dir: Option<String>,
}

fn is_valid_web_dir_segment(raw: &str) -> bool {
    let bytes = raw.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 64
        && bytes[0].is_ascii_alphanumeric()
        && bytes[1..]
            .iter()
            .all(|b| b.is_ascii_alphanumeric() || *b == b'-' || *b == b'_')
        && !matches!(
            raw.to_ascii_uppercase().as_str(),
            "CON"
                | "PRN"
                | "AUX"
                | "NUL"
                | "COM1"
                | "COM2"
                | "COM3"
                | "COM4"
                | "COM5"
                | "COM6"
                | "COM7"
                | "COM8"
                | "COM9"
                | "LPT1"
                | "LPT2"
                | "LPT3"
                | "LPT4"
                | "LPT5"
                | "LPT6"
                | "LPT7"
                | "LPT8"
                | "LPT9"
        )
}

fn upsert_toml_outliner_keys(raw: &str, updates: &[(String, Option<String>)]) -> String {
    let mut out_lines: Vec<String> = Vec::new();
    let mut seen_outliner = false;
    let mut in_outliner = false;
    let mut handled: Vec<bool> = vec![false; updates.len()];
    let flush_missing = |out: &mut Vec<String>, handled: &mut [bool]| {
        for (idx, (k, v_opt)) in updates.iter().enumerate() {
            if !handled[idx]
                && let Some(v) = v_opt
            {
                out.push(format!("{k} = \"{v}\""));
            }
            handled[idx] = true;
        }
    };
    for line in raw.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            if in_outliner {
                flush_missing(&mut out_lines, &mut handled);
            }
            in_outliner = trimmed == "[outliner]";
            if in_outliner {
                seen_outliner = true;
            }
            out_lines.push(line.to_owned());
            continue;
        }
        if in_outliner
            && let Some((k, _)) = line.split_once('=')
            && let Some(pos) = updates.iter().position(|(uk, _)| uk == k.trim())
        {
            handled[pos] = true;
            if let Some(val) = &updates[pos].1 {
                out_lines.push(format!("{} = \"{val}\"", updates[pos].0));
            }
            continue;
        }
        out_lines.push(line.to_owned());
    }
    if in_outliner {
        flush_missing(&mut out_lines, &mut handled);
    }
    if !seen_outliner {
        if !out_lines.is_empty() && !out_lines.last().is_some_and(String::is_empty) {
            out_lines.push(String::new());
        }
        out_lines.push("[outliner]".to_owned());
        flush_missing(&mut out_lines, &mut handled);
    }
    let mut rendered = out_lines.join("\n");
    rendered.push('\n');
    rendered
}

/// Atomically updates `<vault_root>/.srx/logseq.toml` `[outliner]` settings while preserving `favorites`.
pub fn update_web_vault_settings(
    vault_root: &std::path::Path,
    patch: &WebVaultSettingsPatch,
) -> Result<WebVaultSettings, String> {
    let existing = read_web_vault_settings(vault_root);
    let mut final_pages = existing.pages_dir;
    let mut final_journals = existing.journals_dir;
    let mut updates: Vec<(String, Option<String>)> = Vec::new();
    if let Some(fmt) = &patch.preferred_format {
        if fmt.chars().any(srx_proto::is_invisible_or_control) {
            return Err(
                "preferred_format contains forbidden control or invisible characters".to_owned(),
            );
        }
        let lower = fmt.trim().to_ascii_lowercase();
        if !matches!(lower.as_str(), "markdown" | "org") {
            return Err("preferred_format must be 'markdown' or 'org'".to_owned());
        }
        updates.push(("preferred_format".to_owned(), Some(lower)));
    }
    if let Some(wf) = &patch.preferred_workflow {
        if wf.chars().any(srx_proto::is_invisible_or_control) {
            return Err(
                "preferred_workflow contains forbidden control or invisible characters".to_owned(),
            );
        }
        let lower = wf.trim().to_ascii_lowercase();
        let norm = match lower.as_str() {
            "todo" => "todo",
            "now" | "later" => "now",
            _ => return Err("preferred_workflow must be 'todo', 'now', or 'later'".to_owned()),
        };
        updates.push(("preferred_workflow".to_owned(), Some(norm.to_owned())));
    }
    if let Some(home_opt) = &patch.default_home {
        match home_opt {
            None => updates.push(("default_home".to_owned(), None)),
            Some(raw_home) => {
                let Some(clean) = sanitize_web_page_name(raw_home) else {
                    return Err("invalid default_home page name".to_owned());
                };
                if matches!(
                    srx_policy::SecretMatcher::scan(
                        &srx_policy::LinearSecretMatcher::default(),
                        clean.as_bytes()
                    ),
                    srx_policy::ScrubStatus::SecretFound { .. }
                ) {
                    return Err("secret detected in default_home; blocked".to_owned());
                }
                updates.push(("default_home".to_owned(), Some(clean)));
            }
        }
    }
    if let Some(pd) = &patch.pages_dir {
        if pd.chars().any(srx_proto::is_invisible_or_control) {
            return Err("invalid pages_directory segment".to_owned());
        }
        let t = pd.trim();
        if !is_valid_web_dir_segment(t) {
            return Err("invalid pages_directory segment".to_owned());
        }
        final_pages = t.to_owned();
        updates.push(("pages_directory".to_owned(), Some(t.to_owned())));
    }
    if let Some(jd) = &patch.journals_dir {
        if jd.chars().any(srx_proto::is_invisible_or_control) {
            return Err("invalid journals_directory segment".to_owned());
        }
        let t = jd.trim();
        if !is_valid_web_dir_segment(t) {
            return Err("invalid journals_directory segment".to_owned());
        }
        final_journals = t.to_owned();
        updates.push(("journals_directory".to_owned(), Some(t.to_owned())));
    }
    if final_pages.eq_ignore_ascii_case(&final_journals) {
        return Err("pages_directory and journals_directory must differ".to_owned());
    }

    use srx_sys::OsFs;
    let srx_dir = vault_root.join(".srx");
    let root = srx_sys::ensure_clean_dir(&srx_dir, "srx-config-dir")
        .map_err(|e| format!("prepare .srx failed: {e}"))?;
    let cfg_path = srx_dir.join("logseq.toml");
    let raw = match std::fs::symlink_metadata(&cfg_path) {
        Ok(meta) => {
            if meta.file_type().is_symlink() || !meta.file_type().is_file() {
                return Err("refusing non-regular or symlink .srx/logseq.toml".to_owned());
            }
            let bytes = srx_sys::read_regular_file_capped(&cfg_path, 64 * 1024, "outliner config")
                .map_err(|e| format!("read logseq.toml failed: {e}"))?;
            String::from_utf8(bytes).map_err(|e| format!("invalid utf-8 in logseq.toml: {e}"))?
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => String::new(),
        Err(e) => return Err(format!("stat logseq.toml failed: {e}")),
    };
    let rendered = upsert_toml_outliner_keys(&raw, &updates);
    let file_name = cfg_path
        .file_name()
        .and_then(|s| s.to_str())
        .ok_or_else(|| "invalid logseq.toml file name".to_owned())?;
    srx_sys::NativeFs
        .write_atomic_under(&root, file_name, rendered.as_bytes())
        .map_err(|e| format!("write logseq.toml failed: {e}"))?;
    Ok(read_web_vault_settings(vault_root))
}

/// Renders the `0 B JS` SSR `/outliner/settings` page (Operator-only mutation form).
pub fn render_outliner_settings_page(
    settings: &WebVaultSettings,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    let wf_str = if settings.preferred_workflow_later {
        "now"
    } else {
        "todo"
    };
    let home_str = settings.default_home.as_deref().unwrap_or("");
    let mut body = String::from("<h1>Outliner Settings</h1>");
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    body.push_str(&format!(
        "<dl class=\"settings-summary\">\
<dt>Format</dt><dd>{}</dd>\
<dt>Workflow</dt><dd>{}</dd>\
<dt>Default Home</dt><dd>{}</dd>\
<dt>Pages Directory</dt><dd>{}</dd>\
<dt>Journals Directory</dt><dd>{}</dd>\
<dt>Favorites</dt><dd>{}</dd></dl>",
        html_escape(&settings.preferred_format),
        html_escape(wf_str),
        html_escape(if home_str.is_empty() {
            "none"
        } else {
            home_str
        }),
        html_escape(&settings.pages_dir),
        html_escape(&settings.journals_dir),
        settings.favorites.len()
    ));
    if let Some(tok) = session_token
        && is_operator
    {
        let md_sel = if settings.preferred_format == "org" {
            ""
        } else {
            " selected"
        };
        let org_sel = if settings.preferred_format == "org" {
            " selected"
        } else {
            ""
        };
        let todo_sel = if settings.preferred_workflow_later {
            ""
        } else {
            " selected"
        };
        let now_sel = if settings.preferred_workflow_later {
            " selected"
        } else {
            ""
        };
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/settings\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<label>Format <select name=\"preferred_format\"><option value=\"markdown\"{md_sel}>markdown</option><option value=\"org\"{org_sel}>org</option></select></label>\
<label>Workflow <select name=\"preferred_workflow\"><option value=\"todo\"{todo_sel}>todo</option><option value=\"now\"{now_sel}>now</option></select></label>\
<label>Default Home <input type=\"text\" name=\"default_home\" value=\"{}\" placeholder=\"Page name (empty clears)\"></label>\
<label>Pages Directory <input type=\"text\" name=\"pages_directory\" value=\"{}\"></label>\
<label>Journals Directory <input type=\"text\" name=\"journals_directory\" value=\"{}\"></label>\
<button type=\"submit\">Save Settings</button></form>",
            html_escape(tok),
            html_escape(home_str),
            html_escape(&settings.pages_dir),
            html_escape(&settings.journals_dir)
        ));
    }
    ssr_shell("Outliner Settings", &body)
}

fn civil_ymd_from_unix_secs(secs: i64) -> (i32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let z = days.saturating_add(719_468);
    let era = if z >= 0 { z } else { z.saturating_sub(146_096) } / 146_097;
    let doe = (z - era * 146_097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = (y + i64::from(m <= 2)) as i32;
    (year, m as u32, d as u32)
}

fn unix_days_from_civil(y: i32, m: u32, d: u32) -> i64 {
    let y_adj = i64::from(y) - i64::from(m <= 2);
    let era = if y_adj >= 0 { y_adj } else { y_adj - 399 } / 400;
    let yoe = (y_adj - era * 400) as u64;
    let mp = u64::from(if m > 2 { m - 3 } else { m + 9 });
    let doy = (153 * mp + 2) / 5 + u64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + (doe as i64) - 719_468
}

/// Parses `YYYY_MM_DD` or `YYYY-MM-DD` from a journal relative path stem.
pub fn parse_journal_ymd(rel_path: &str) -> Option<(i32, u32, u32)> {
    let file = rel_path.rsplit('/').next()?;
    let stem = file
        .strip_suffix(".md")
        .or_else(|| file.strip_suffix(".org"))?;
    let bytes = stem.as_bytes();
    if bytes.len() != 10 {
        return None;
    }
    let sep = bytes[4];
    if (sep != b'_' && sep != b'-') || bytes[7] != sep {
        return None;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y = stem[..4].parse::<i32>().ok()?;
    let m = stem[5..7].parse::<u32>().ok()?;
    let d = stem[8..10].parse::<u32>().ok()?;
    if !(1..=12).contains(&m) || !(1..=31).contains(&d) {
        return None;
    }
    Some((y, m, d))
}

/// Formats today's dated journal path honoring `.srx/logseq.toml` dir and `.org`/`.md` format.
pub fn today_journal_rel_path(workspace_dir: &std::path::Path, now_secs: i64) -> String {
    let settings = read_web_vault_settings(workspace_dir);
    let ext = if settings.preferred_format == "org" {
        "org"
    } else {
        "md"
    };
    let (y, m, d) = civil_ymd_from_unix_secs(now_secs);
    format!("{}/{y:04}_{m:02}_{d:02}.{ext}", settings.journals_dir)
}

/// Formats today's UTC default journal path without reading disk.
pub fn default_today_journal_rel_path(now_secs: i64) -> String {
    let (y, m, d) = civil_ymd_from_unix_secs(now_secs);
    format!("journals/{y:04}_{m:02}_{d:02}.md")
}

/// Shifts a dated journal path by `delta_days`, preserving its directory and extension.
pub fn shift_journal_rel_path_in_place(rel_path: &str, delta_days: i64) -> Option<String> {
    let (y, m, d) = parse_journal_ymd(rel_path)?;
    let (dir, file) = match rel_path.rsplit_once('/') {
        Some((dir, file)) => (dir, file),
        None => ("journals", rel_path),
    };
    let ext = if file.ends_with(".org") { "org" } else { "md" };
    let base_days = unix_days_from_civil(y, m, d);
    let (ny, nm, nd) = civil_ymd_from_unix_secs(base_days.saturating_add(delta_days) * 86_400);
    Some(format!("{dir}/{ny:04}_{nm:02}_{nd:02}.{ext}"))
}

fn slug_from_note_rel_path(rel_path: &str) -> String {
    let file = rel_path.rsplit('/').next().unwrap_or(rel_path);
    let stem = file
        .strip_suffix(".md")
        .or_else(|| file.strip_suffix(".org"))
        .unwrap_or(file);
    stem.to_ascii_lowercase()
}

fn note_href(slug: &str) -> String {
    format!("/notes/{}", percent_encode_query_value(slug))
}

/// Safely reads a vault-relative regular note (`<= 600 KiB`), refusing symlinks and traversal.
pub fn safe_read_vault_note(
    vault_root: &std::path::Path,
    rel_path: &str,
) -> Result<Option<(String, [u8; 32])>, WebError> {
    if !srx_policy::is_safe_vault_rel_path(rel_path) {
        return Err(WebError::Forbidden(
            "Unsafe vault note path rejected.".to_owned(),
        ));
    }
    let mut cur = vault_root.to_path_buf();
    let parts: Vec<&str> = rel_path.split('/').collect();
    for seg in &parts[..parts.len().saturating_sub(1)] {
        cur.push(seg);
        if let Ok(m) = std::fs::symlink_metadata(&cur)
            && (m.file_type().is_symlink() || !m.file_type().is_dir())
        {
            return Err(WebError::Forbidden(
                "Intermediate vault directory is not safe.".to_owned(),
            ));
        }
    }
    let candidate = vault_root.join(rel_path);
    let meta = match std::fs::symlink_metadata(&candidate) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(WebError::BadRequest(format!("stat failed: {e}"))),
    };
    if !meta.file_type().is_file() {
        return Err(WebError::Forbidden(
            "Refusing non-regular file or symlink.".to_owned(),
        ));
    }
    if meta.len() > MAX_WEB_OUTLINER_FILE_BYTES {
        return Err(WebError::BadRequest(
            "Note exceeds 600 KiB outliner limit.".to_owned(),
        ));
    }
    let bytes =
        srx_sys::read_regular_file_capped(&candidate, MAX_WEB_OUTLINER_FILE_BYTES, "vault note")
            .map_err(|e| match e {
                srx_sys::SysError::PathTraversal(msg) => WebError::Forbidden(msg),
                other => WebError::BadRequest(format!("{other}")),
            })?;
    let text = String::from_utf8(bytes).map_err(|e| WebError::BadRequest(format!("{e}")))?;
    let digest = srx_editor::compute_streamed_blake3(&srx_editor::RopeBuffer::from_str(&text));
    Ok(Some((text, digest)))
}

fn is_bidi_or_tag(ch: char) -> bool {
    srx_proto::is_invisible_format(ch)
}

/// Escapes HTML special characters and strips control/BiDi/Unicode-tag characters.
fn html_escape(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if (ch.is_control() && ch != '\n' && ch != '\t') || is_bidi_or_tag(ch) {
            continue;
        }
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#x27;"),
            _ => out.push(ch),
        }
    }
    out
}

fn percent_encode_query_value(input: &str) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(input.len());
    for ch in input.chars() {
        if ch.is_control() || is_bidi_or_tag(ch) {
            continue;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.' | '~' | '/') {
            out.push(ch);
        } else {
            let mut buf = [0u8; 4];
            for b in ch.encode_utf8(&mut buf).as_bytes() {
                let _ = write!(&mut out, "%{b:02X}");
            }
        }
    }
    out
}

fn ssr_shell(title: &str, body: &str) -> String {
    format!(
        "<!doctype html><html lang=\"en\"><head><meta charset=\"utf-8\">\
<meta name=\"viewport\" content=\"width=device-width,initial-scale=1\">\
<title>{} — Sharbh Outliner</title>\
<link rel=\"stylesheet\" href=\"/assets/app.css\">\
<link rel=\"stylesheet\" href=\"/assets/theme/sharbh/dark/std.css\">\
</head>\
<body>\
<header class=\"site-header\"><div class=\"header-inner\">\
<a class=\"brand\" href=\"/\"><span class=\"brand-mark\">SR</span>SHARBH OUTLINER <span class=\"badge badge-ok\">0 B JS</span></a>\
<nav class=\"nav-primary\" aria-label=\"Outliner navigation\">\
<a href=\"/notes\">Notes</a>\
<a href=\"/journal\">Journal</a>\
<a href=\"/agenda\">Agenda</a>\
<a href=\"/neighbors\">Neighbors</a>\
<a href=\"/srs\">SRS</a>\
<a href=\"/graph\">Graph</a>\
<a href=\"/datalog\">Datalog</a>\
<a href=\"/whiteboard\">Whiteboard</a>\
<a href=\"/pdf\">PDF Notes</a>\
<a href=\"/outliner\">Editor</a>\
<a href=\"/outliner/settings\">Settings</a>\
</nav>\
</div></header>\
<main class=\"wrap srx-prose\">{}</main>\
<footer class=\"footer\">Sharbh Outliner &middot; Apache-2.0 &middot; 0 Cookies &middot; 0 Web Storage &middot; 0 B JS</footer>\
</body></html>",
        html_escape(title),
        body
    )
}

/// Renders the `0 B JS` SSR `/notes` page catalog (`DOCUMENT_CSP`).
pub fn render_notes_page(pages: &GraphPageListResp, status: Option<&GraphStatusResp>) -> String {
    render_notes_page_filtered(pages, status, "", "", &[])
}

/// Renders the `0 B JS` SSR `/notes` page catalog with filter, quick-create, and Favorites.
pub fn render_notes_page_filtered(
    pages: &GraphPageListResp,
    status: Option<&GraphStatusResp>,
    query: &str,
    namespace: &str,
    favorites: &[String],
) -> String {
    render_notes_page_with_home(pages, status, query, namespace, favorites, None)
}

/// Renders the `0 B JS` SSR `/notes` page catalog with optional `Home` link, filter, quick-create, and Favorites.
pub fn render_notes_page_with_home(
    pages: &GraphPageListResp,
    status: Option<&GraphStatusResp>,
    query: &str,
    namespace: &str,
    favorites: &[String],
    default_home: Option<&str>,
) -> String {
    render_notes_page_full(
        pages,
        status,
        query,
        namespace,
        favorites,
        default_home,
        None,
        false,
    )
}

/// Renders the `0 B JS` SSR `/notes` page catalog with Operator-only `POST /outliner/page/create`.
#[allow(clippy::too_many_arguments)]
pub fn render_notes_page_full(
    pages: &GraphPageListResp,
    status: Option<&GraphStatusResp>,
    query: &str,
    namespace: &str,
    favorites: &[String],
    default_home: Option<&str>,
    session_token: Option<&str>,
    is_operator: bool,
) -> String {
    let mut body = String::from("<h1>Notes</h1>");
    if let Some(st) = status {
        body.push_str(&format!(
            "<p data-graph-rev=\"{}\">{} pages · {} blocks · bullet {} · prose {} · worker {}</p>",
            st.graph_rev,
            st.page_count,
            st.block_count,
            st.bullet_page_count,
            st.prose_page_count,
            if st.worker_active {
                "active"
            } else {
                "dormant"
            }
        ));
    } else {
        body.push_str("<p>Graph worker dormant (0 B browser storage).</p>");
    }
    if let Some(home) = default_home {
        body.push_str(&format!(
            "<p>Home: <a href=\"{}\">{}</a></p>",
            note_href(&home.to_ascii_lowercase()),
            html_escape(home)
        ));
    }
    body.push_str(&format!(
        "<form method=\"get\" action=\"/notes\">\
<input type=\"text\" name=\"q\" aria-label=\"Filter notes\" value=\"{}\" placeholder=\"Filter notes...\">\
<input type=\"text\" name=\"ns\" aria-label=\"Namespace prefix\" value=\"{}\" placeholder=\"Namespace prefix\">\
<button type=\"submit\">Filter</button></form>\
<form method=\"get\" action=\"/outliner\">\
<input type=\"text\" name=\"path\" aria-label=\"Page path\" placeholder=\"pages/new-note.md\">\
<button type=\"submit\">Open / Create</button></form>",
        html_escape(query),
        html_escape(namespace)
    ));
    if let Some(tok) = session_token
        && is_operator
    {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/page/create\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"text\" name=\"title\" aria-label=\"New page title\" placeholder=\"New page title (e.g. Project/Spec)\">\
<button type=\"submit\">Create Page</button></form>",
            html_escape(tok)
        ));
    }
    if !favorites.is_empty() {
        body.push_str("<section><h2>Favorites</h2><ul>");
        for fav in favorites.iter().take(24) {
            body.push_str(&format!(
                "<li><a href=\"{}\">★ {}</a></li>",
                note_href(&fav.to_ascii_lowercase()),
                html_escape(fav)
            ));
        }
        body.push_str("</ul></section>");
    }
    let needle = query.trim().to_ascii_lowercase();
    let mut shown = 0usize;
    body.push_str("<ul>");
    for page in &pages.pages {
        if !needle.is_empty()
            && !page.title.to_ascii_lowercase().contains(&needle)
            && !page.slug.to_ascii_lowercase().contains(&needle)
            && !page.rel_path.to_ascii_lowercase().contains(&needle)
        {
            continue;
        }
        shown += 1;
        let grammar = if page.grammar == 0 { "bullet" } else { "prose" };
        body.push_str(&format!(
            "<li><a href=\"{}\">{}</a> <small>({})</small> · <a href=\"/journal?path={}\">View</a> · <a href=\"/outliner?path={}\">Edit</a></li>",
            note_href(&page.slug),
            html_escape(&page.title),
            grammar,
            percent_encode_query_value(&page.rel_path),
            percent_encode_query_value(&page.rel_path)
        ));
    }
    if shown == 0 {
        if needle.is_empty() {
            body.push_str("<li>No indexed pages in this vault.</li>");
        } else {
            body.push_str("<li>No indexed pages match this filter.</li>");
        }
    }
    body.push_str("</ul>");
    ssr_shell("Notes", &body)
}

/// Renders the `0 B JS` SSR `/journal` view with optional linked/unlinked backlinks.
pub fn render_journal_page(
    rel_path: &str,
    markdown: &str,
    backlinks: Option<&GraphBacklinksResp>,
) -> String {
    render_journal_page_interactive(rel_path, markdown, backlinks, None, None, false)
}

fn bytes_to_hex(bytes: &[u8; 32]) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(64);
    for b in bytes {
        let _ = write!(&mut out, "{b:02x}");
    }
    out
}

fn render_inline_spans_html(spans: &[srx_editor::outliner::InlineSpan]) -> String {
    use srx_editor::outliner::InlineSpan;
    let mut out = String::new();
    for span in spans {
        match span {
            InlineSpan::Text(s) => out.push_str(&html_escape(s)),
            InlineSpan::Bold(s) => {
                out.push_str(&format!("<strong>{}</strong>", html_escape(s)));
            }
            InlineSpan::Italic(s) => {
                out.push_str(&format!("<em>{}</em>", html_escape(s)));
            }
            InlineSpan::Code(s) => {
                out.push_str(&format!("<code>{}</code>", html_escape(s)));
            }
            InlineSpan::Highlight(s) => {
                out.push_str(&format!("<mark>{}</mark>", html_escape(s)));
            }
            InlineSpan::Strike(s) => {
                out.push_str(&format!("<del>{}</del>", html_escape(s)));
            }
            InlineSpan::Cloze(s) => {
                out.push_str(&format!(
                    "<details><summary>Cloze</summary>{}</details>",
                    html_escape(s)
                ));
            }
            InlineSpan::Query(q) => {
                let expr = format!("{{{{query {q}}}}}");
                out.push_str(&format!(
                    "<a href=\"/agenda?q={}\">query</a>",
                    percent_encode_query_value(&expr)
                ));
            }
            InlineSpan::WikiLink(t) => {
                out.push_str(&format!(
                    "<a href=\"{}\">[[{}]]</a>",
                    note_href(&t.trim().to_ascii_lowercase()),
                    html_escape(t)
                ));
            }
            InlineSpan::Tag(t) => {
                let tag_q = format!("(tag {})", t.trim().to_ascii_lowercase());
                out.push_str(&format!(
                    "<a href=\"/agenda?q={}\">#{}</a>",
                    percent_encode_query_value(&tag_q),
                    html_escape(t)
                ));
            }
            InlineSpan::BlockRef(u) => {
                out.push_str(&format!("<code>(({}))</code>", html_escape(u)));
            }
            InlineSpan::EmbedPage(p) => {
                out.push_str(&format!(
                    "<a href=\"{}\">Embed: {}</a>",
                    note_href(&p.trim().to_ascii_lowercase()),
                    html_escape(p)
                ));
            }
            InlineSpan::EmbedBlock(u) => {
                out.push_str(&format!(
                    "<span>Embed block: <code>{}</code></span>",
                    html_escape(u)
                ));
            }
            InlineSpan::Math(m) => {
                out.push_str(&format!(
                    "<code class=\"math-inline\">{}</code>",
                    html_escape(m)
                ));
            }
            InlineSpan::DisplayMath(m) => {
                out.push_str(&format!(
                    "<pre class=\"math-display\"><code>{}</code></pre>",
                    html_escape(m)
                ));
            }
            InlineSpan::EmbedCode(c) => {
                out.push_str(&format!(
                    "<span>Code embed: <code>{}</code></span>",
                    html_escape(c)
                ));
            }
            InlineSpan::EmbedThread(t) => {
                out.push_str(&format!(
                    "<span>Thread embed: <code>{}</code></span>",
                    html_escape(t)
                ));
            }
            InlineSpan::EmbedTerminal(t) => {
                out.push_str(&format!(
                    "<span>Terminal embed: <code>{}</code></span>",
                    html_escape(t)
                ));
            }
            InlineSpan::Url(u) => {
                let trimmed = u.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("https://") || lower.starts_with("http://") {
                    out.push_str(&format!(
                        "<a href=\"{}\" rel=\"noreferrer noopener\">{}</a>",
                        html_escape(trimmed),
                        html_escape(trimmed)
                    ));
                } else {
                    out.push_str(&html_escape(trimmed));
                }
            }
            InlineSpan::ExternalLink { label, url } => {
                let trimmed = url.trim();
                let lower = trimmed.to_ascii_lowercase();
                if lower.starts_with("https://") || lower.starts_with("http://") {
                    out.push_str(&format!(
                        "<a href=\"{}\" rel=\"noreferrer noopener\">{}</a>",
                        html_escape(trimmed),
                        html_escape(label)
                    ));
                } else {
                    out.push_str(&html_escape(label));
                }
            }
        }
    }
    out
}

/// Renders structured `0 B JS` outliner blocks with clickable links and Operator task toggle forms.
pub fn render_outliner_blocks_html(
    rel_path: &str,
    markdown: &str,
    blake3_hex: &str,
    session_token: Option<&str>,
    is_operator: bool,
) -> String {
    let tree = srx_editor::outliner::parse_outliner(rel_path, true, markdown);
    let mut out = String::new();
    if !tree.page_properties.is_empty() {
        out.push_str("<dl class=\"page-props\">");
        for prop in tree.page_properties.iter().take(16) {
            out.push_str(&format!(
                "<dt>{}</dt><dd>{}",
                html_escape(&prop.key),
                html_escape(&prop.value)
            ));
            if let Some(tok) = session_token
                && is_operator
            {
                out.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/page/property\" class=\"inline-form\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"key\" value=\"{}\">\
<input type=\"hidden\" name=\"value\" value=\"\">\
<button type=\"submit\" title=\"Delete page property\">×</button></form>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex),
                    html_escape(&prop.key)
                ));
            }
            out.push_str("</dd>");
        }
        out.push_str("</dl>");
    }
    if let Some(tok) = session_token
        && is_operator
    {
        out.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/page/property\" class=\"page-prop-form\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"text\" name=\"key\" aria-label=\"Property key\" placeholder=\"alias / tags / public\">\
<input type=\"text\" name=\"value\" aria-label=\"Property value\" placeholder=\"value (blank deletes)\">\
<button type=\"submit\">Set Page Prop</button></form>",
            html_escape(tok),
            html_escape(rel_path),
            html_escape(blake3_hex)
        ));
    }
    if tree.blocks.is_empty() {
        return out;
    }
    let collapsed_set = srx_editor::outliner::initial_collapsed_indices(&tree);
    out.push_str("<ul class=\"outliner-blocks\">");
    let mut hidden_below_depth: Option<u16> = None;
    for (idx, block) in tree.blocks.iter().enumerate() {
        if let Some(d) = hidden_below_depth {
            if block.depth > d {
                continue;
            }
            hidden_below_depth = None;
        }
        let is_collapsed = collapsed_set.contains(&idx);
        let has_children = tree
            .blocks
            .get(idx + 1)
            .is_some_and(|n| n.depth > block.depth);
        let mut hidden_count = 0usize;
        if is_collapsed {
            for later in &tree.blocks[idx + 1..] {
                if later.depth > block.depth {
                    hidden_count += 1;
                } else {
                    break;
                }
            }
            hidden_below_depth = Some(block.depth);
        }
        if is_collapsed {
            out.push_str(&format!(
                "<li data-depth=\"{}\" data-collapsed=\"true\">",
                block.depth
            ));
        } else {
            out.push_str(&format!("<li data-depth=\"{}\">", block.depth));
        }
        if let Some(tok) = session_token
            && is_operator
            && (has_children || is_collapsed)
        {
            let fold_glyph = if is_collapsed { "▸" } else { "▾" };
            out.push_str(&format!(
                "<form method=\"post\" action=\"/outliner/block/collapse\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">{fold_glyph}</button></form> ",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
        }
        if let Some(tok) = session_token
            && is_operator
            && let Some(marker) = block.task_state
        {
            out.push_str(&format!(
                "<form method=\"post\" action=\"/outliner/task/toggle\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">✓ {}</button></form> ",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex),
                html_escape(marker.as_keyword())
            ));
        }
        out.push_str(&render_inline_spans_html(&block.spans));
        if is_collapsed && hidden_count > 0 {
            out.push_str(&format!(
                " <span class=\"collapsed-count\">(+{hidden_count} hidden)</span>"
            ));
        }
        if let Some(due_ns) = block.due_ns() {
            let (y, m, d) = civil_ymd_from_unix_secs(due_ns / 1_000_000_000);
            out.push_str(&format!(
                " <span class=\"due-badge\">due {y:04}-{m:02}-{d:02}</span>"
            ));
        }
        let lb = srx_editor::outliner::parse_block_logbook(markdown, block);
        if lb.active_clock_start.is_some() {
            out.push_str(" <span class=\"clock-badge\">⏱ running</span>");
        } else if lb.total_seconds > 0 {
            out.push_str(&format!(
                " <span class=\"clock-badge\">⏱ {}</span>",
                srx_editor::outliner::format_logbook_duration(lb.total_seconds)
            ));
        }
        if let Some(callout) = srx_editor::outliner::parse_block_callout(markdown, block) {
            out.push_str(&format!(
                " <aside class=\"callout {}\"><strong>{}</strong> {}</aside>",
                callout.kind.css_class(),
                html_escape(callout.kind.label()),
                html_escape(&callout.body)
            ));
        }
        if let Some(tok) = session_token
            && is_operator
        {
            let prio_label = match block.priority {
                Some(1) => "[#A]",
                Some(2) => "[#B]",
                Some(3) => "[#C]",
                _ => "#",
            };
            out.push_str(&format!(
                " <form method=\"post\" action=\"/outliner/priority/cycle\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">{prio_label}</button></form>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
            out.push_str(&format!(
                " <form method=\"post\" action=\"/outliner/block/clock\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">⏱</button></form>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
            out.push_str(&format!(
                " <form method=\"post\" action=\"/outliner/block/uuid\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">((id))</button></form>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
            if block.depth > 0 {
                out.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/block/outdent\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">←</button></form>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex)
                ));
            }
            if idx > 0 {
                out.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/block/indent\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">→</button></form>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex)
                ));
            }
            if idx > 0 {
                out.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/block/move\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<input type=\"hidden\" name=\"direction\" value=\"up\">\
<button type=\"submit\">↑</button></form>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex)
                ));
            }
            if idx + 1 < tree.blocks.len() {
                out.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/block/move\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<input type=\"hidden\" name=\"direction\" value=\"down\">\
<button type=\"submit\">↓</button></form>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex)
                ));
            }
            let b_start = (block.content_range.start.0 as usize).min(markdown.len());
            let b_end = (block.content_range.end.0 as usize).min(markdown.len());
            if let Some(slice) = markdown.get(b_start..b_end) {
                let first_line = slice
                    .split('\n')
                    .next()
                    .unwrap_or("")
                    .trim_end_matches('\r');
                out.push_str(&format!(
                    " <details><summary>Edit</summary><form method=\"post\" action=\"/outliner/block/edit\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<input type=\"text\" name=\"body\" aria-label=\"Block text\" value=\"{}\">\
<button type=\"submit\">Save</button></form></details>",
                    html_escape(tok),
                    html_escape(rel_path),
                    html_escape(blake3_hex),
                    html_escape(first_line)
                ));
            }
            out.push_str(&format!(
                " <details><summary>Plan</summary><form method=\"post\" action=\"/outliner/block/plan\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<select name=\"kind\" aria-label=\"Date type\"><option value=\"scheduled\">SCHEDULED</option><option value=\"deadline\">DEADLINE</option></select>\
<input type=\"text\" name=\"date\" aria-label=\"Date\" placeholder=\"YYYY-MM-DD (empty clears)\">\
<input type=\"text\" name=\"repeater\" aria-label=\"Repeat interval\" placeholder=\"+1w\">\
<button type=\"submit\">Set</button></form></details>\
 <details><summary>Prop</summary><form method=\"post\" action=\"/outliner/block/property\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<input type=\"text\" name=\"key\" aria-label=\"Property key\" placeholder=\"key\">\
<input type=\"text\" name=\"value\" aria-label=\"Property value\" placeholder=\"value (empty deletes)\">\
<button type=\"submit\">Save</button></form></details>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex),
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
            out.push_str(&format!(
                " <form method=\"post\" action=\"/outliner/block/delete\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{idx}\">\
<button type=\"submit\">Delete</button></form>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(blake3_hex)
            ));
        }
        out.push_str("</li>");
    }
    out.push_str("</ul>");
    out
}

/// Lists up to `32` unique sorted `template:: <name>` entries under configured `pages_dir` (`<= 128` files).
pub fn list_web_vault_templates(workspace_dir: &std::path::Path) -> Vec<String> {
    let settings = read_web_vault_settings(workspace_dir);
    let pages_dir = workspace_dir.join(&settings.pages_dir);
    let Ok(entries) = std::fs::read_dir(&pages_dir) else {
        return Vec::new();
    };
    let mut names = Vec::new();
    for entry in entries.flatten().take(128) {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.ends_with(".md") && !fname.ends_with(".org") {
            continue;
        }
        let rel = format!("{}/{fname}", settings.pages_dir);
        let Ok(Some((text, _))) = safe_read_vault_note(workspace_dir, &rel) else {
            continue;
        };
        let tree = srx_editor::outliner::parse_outliner(&rel, true, &text);
        for tpl in srx_editor::outliner::extract_templates(&text, &tree) {
            if names.len() >= 32 {
                break;
            }
            if !names
                .iter()
                .any(|n: &String| n.eq_ignore_ascii_case(&tpl.name))
            {
                names.push(tpl.name);
            }
        }
        if names.len() >= 32 {
            break;
        }
    }
    names.sort_by_key(|a| a.to_ascii_lowercase());
    names
}

/// Finds a named template across the active note and configured `pages_dir` (`<= 128` files).
pub fn find_web_vault_template(
    workspace_dir: &std::path::Path,
    active_rel: &str,
    active_md: &str,
    template_name: &str,
) -> Option<srx_editor::outliner::OutlinerTemplate> {
    let needle = template_name.trim();
    if needle.is_empty() || needle.chars().count() > 128 {
        return None;
    }
    let active_tree = srx_editor::outliner::parse_outliner(active_rel, true, active_md);
    if let Some(tpl) = srx_editor::outliner::extract_templates(active_md, &active_tree)
        .into_iter()
        .find(|t| t.name.eq_ignore_ascii_case(needle))
    {
        return Some(tpl);
    }
    let settings = read_web_vault_settings(workspace_dir);
    let pages_dir = workspace_dir.join(&settings.pages_dir);
    let entries = std::fs::read_dir(&pages_dir).ok()?;
    for entry in entries.flatten().take(128) {
        let path = entry.path();
        let Some(fname) = path.file_name().and_then(|n| n.to_str()) else {
            continue;
        };
        if !fname.ends_with(".md") && !fname.ends_with(".org") {
            continue;
        }
        let rel = format!("{}/{fname}", settings.pages_dir);
        let Ok(Some((text, _))) = safe_read_vault_note(workspace_dir, &rel) else {
            continue;
        };
        let tree = srx_editor::outliner::parse_outliner(&rel, true, &text);
        if let Some(tpl) = srx_editor::outliner::extract_templates(&text, &tree)
            .into_iter()
            .find(|t| t.name.eq_ignore_ascii_case(needle))
        {
            return Some(tpl);
        }
    }
    None
}

/// Renders the `0 B JS` interactive `/journal` view with rich blocks, task toggles, and append form.
pub fn render_journal_page_interactive(
    rel_path: &str,
    markdown: &str,
    backlinks: Option<&GraphBacklinksResp>,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    render_journal_page_with_templates(
        rel_path,
        markdown,
        backlinks,
        session_token,
        notice,
        is_operator,
        &[],
    )
}

/// Renders the `0 B JS` interactive `/journal` view including an Operator template selector form.
/// Renders the `0 B JS` SSR `/journal` view with optional template insert form.
pub fn render_journal_page_with_templates(
    rel_path: &str,
    markdown: &str,
    backlinks: Option<&GraphBacklinksResp>,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
    templates: &[String],
) -> String {
    render_journal_page_full(
        rel_path,
        markdown,
        backlinks,
        session_token,
        notice,
        is_operator,
        templates,
        false,
    )
}

/// Renders the `0 B JS` SSR `/journal` or `/notes/:slug` view with optional template and favorite forms.
#[allow(clippy::too_many_arguments)]
pub fn render_journal_page_full(
    rel_path: &str,
    markdown: &str,
    backlinks: Option<&GraphBacklinksResp>,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
    templates: &[String],
    is_favorite: bool,
) -> String {
    let digest = srx_editor::compute_streamed_blake3(&srx_editor::RopeBuffer::from_str(markdown));
    let blake3_hex = bytes_to_hex(&digest);
    let mut body = format!("<h1>{}</h1>", html_escape(rel_path));
    let slug = slug_from_note_rel_path(rel_path);
    let mut nav_parts = Vec::new();
    if let Some(prev) = shift_journal_rel_path_in_place(rel_path, -1) {
        nav_parts.push(format!(
            "<a href=\"/journal?path={}\">Prev</a>",
            percent_encode_query_value(&prev)
        ));
        nav_parts.push("<a href=\"/journal\">Today</a>".to_owned());
    }
    if let Some(next) = shift_journal_rel_path_in_place(rel_path, 1) {
        nav_parts.push(format!(
            "<a href=\"/journal?path={}\">Next</a>",
            percent_encode_query_value(&next)
        ));
    }
    nav_parts.push(format!(
        "<a href=\"/outliner?path={}\">Edit in Outliner</a>",
        percent_encode_query_value(rel_path)
    ));
    nav_parts.push(format!(
        "<a href=\"/neighbors?slug={}\">Neighbors</a>",
        percent_encode_query_value(&slug)
    ));
    body.push_str(&format!("<p>{}</p>", nav_parts.join(" · ")));
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    if let Some(tok) = session_token
        && is_operator
    {
        let fav_label = if is_favorite {
            "★ Unfavorite"
        } else {
            "☆ Favorite"
        };
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/favorite/toggle\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"slug\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<button type=\"submit\">{fav_label}</button></form>",
            html_escape(tok),
            html_escape(&slug),
            html_escape(rel_path)
        ));
        if !rel_path.starts_with("journals/") {
            body.push_str(&format!(
                "<details><summary>Rename Page</summary><form method=\"post\" action=\"/outliner/page/rename\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"text\" name=\"new_title\" aria-label=\"New page title\" placeholder=\"New page title\">\
<button type=\"submit\">Rename</button></form></details>",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(&blake3_hex)
            ));
        }
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/journal/append\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"text\" name=\"text\" aria-label=\"Quick capture text\" placeholder=\"Quick capture bullet...\">\
<button type=\"submit\">Append Bullet</button></form>",
            html_escape(tok),
            html_escape(rel_path)
        ));
        if !templates.is_empty() {
            body.push_str(&format!(
                "<form method=\"post\" action=\"/outliner/template/apply\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<select name=\"template\" aria-label=\"Template\">",
                html_escape(tok),
                html_escape(rel_path),
                html_escape(&blake3_hex)
            ));
            for name in templates.iter().take(32) {
                let esc = html_escape(name);
                body.push_str(&format!("<option value=\"{esc}\">{esc}</option>"));
            }
            body.push_str("</select><button type=\"submit\">Insert Template</button></form>");
        }
    }
    body.push_str(&render_outliner_blocks_html(
        rel_path,
        markdown,
        &blake3_hex,
        session_token,
        is_operator,
    ));
    body.push_str(&format!(
        "<details><summary>Raw Markdown</summary><pre>{}</pre></details>",
        html_escape(markdown)
    ));
    if let Some(bl) = backlinks {
        body.push_str(&format!(
            "<section><h2>Backlinks ({})</h2><ul>",
            bl.hits.len()
        ));
        for hit in &bl.hits {
            let kind = if hit.linked { "linked" } else { "unlinked" };
            body.push_str(&format!(
                "<li><a href=\"{}\"><strong>{}</strong></a> [{}]: {}",
                note_href(&hit.src_slug),
                html_escape(&hit.src_slug),
                kind,
                html_escape(&hit.snippet_redacted)
            ));
            if !hit.linked
                && let Some(tok) = session_token
                && is_operator
            {
                body.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/mention/link\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"src_rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"block_idx\" value=\"{}\">\
<input type=\"hidden\" name=\"target\" value=\"{}\">\
<input type=\"hidden\" name=\"return_path\" value=\"{}\">\
<button type=\"submit\">Link</button></form>",
                    html_escape(tok),
                    html_escape(&hit.src_rel_path),
                    hit.ord,
                    html_escape(&slug),
                    html_escape(rel_path)
                ));
            }
            body.push_str("</li>");
        }
        body.push_str("</ul></section>");
    }
    ssr_shell(rel_path, &body)
}

/// Renders the `0 B JS` SSR `/agenda` flat query view (`DOCUMENT_CSP`).
pub fn render_agenda_page(query: &GraphQueryResp) -> String {
    render_agenda_page_with_query("(task TODO)", query)
}

/// Renders the `0 B JS` SSR `/agenda` view with an editable query form and clickable note links.
pub fn render_agenda_page_with_query(query_expr: &str, query: &GraphQueryResp) -> String {
    let mut body = format!(
        "<h1>Agenda</h1><form method=\"get\" action=\"/agenda\"><input type=\"text\" name=\"q\" aria-label=\"Agenda query\" value=\"{}\" placeholder=\"(task TODO)\"><button type=\"submit\">Run Agenda</button></form>",
        html_escape(query_expr)
    );
    if let Some(diag) = &query.diagnostic {
        body.push_str(&format!(
            "<p role=\"alert\">[{}] {}</p>",
            html_escape(&diag.code),
            html_escape(&diag.message)
        ));
    }
    body.push_str("<ul>");
    for row in &query.rows {
        let state = row.task_state.as_deref().unwrap_or("NOTE");
        body.push_str(&format!(
            "<li><strong>{}</strong> · <a href=\"{}\">{}</a> — {}</li>",
            html_escape(state),
            note_href(&row.slug),
            html_escape(&row.slug),
            html_escape(&row.body_redacted)
        ));
    }
    if query.rows.is_empty() {
        body.push_str("<li>No matching tasks.</li>");
    }
    body.push_str("</ul>");
    ssr_shell("Agenda", &body)
}

/// Renders the `0 B JS` SSR `/neighbors` 1–2 hop explorer tree (`DOCUMENT_CSP`).
pub fn render_neighbors_page(model: &NeighborTreeModel) -> String {
    let mut body = format!(
        "<h1>Neighbors: {}</h1><p>Depth: {} hop(s) · {} node(s) · {} edge(s)</p><ul>",
        html_escape(&model.center_slug),
        model.max_depth,
        model.nodes.len(),
        model.edges.len()
    );
    for node in &model.nodes {
        body.push_str(&format!(
            "<li>h{} <a href=\"{}\"><strong>{}</strong></a> ({})</li>",
            node.hop,
            note_href(&node.slug),
            html_escape(&node.title),
            html_escape(&node.slug)
        ));
    }
    body.push_str("</ul>");
    ssr_shell("Neighbors", &body)
}

/// Renders the opt-in `/outliner` shell paired with `EDITOR_DOCUMENT_CSP` (0 B storage).
pub fn render_outliner_island_page(rel_path: &str) -> String {
    let body = format!(
        "<h1>Outliner Editor</h1><p>Target: {}</p><p>Zero persistent browser storage (FF-185).</p>",
        html_escape(rel_path)
    );
    ssr_shell("Outliner Editor", &body)
}

/// Renders the `0 B JS` SSR `/outliner` editor with CAS form saves for authenticated Operators.
pub fn render_outliner_editor_page(
    rel_path: &str,
    markdown: &str,
    blake3_hex: &str,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    let mut body = format!("<h1>Outliner Editor: {}</h1>", html_escape(rel_path));
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    if let Some(tok) = session_token
        && is_operator
    {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/save\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"rel_path\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_len\" value=\"{}\">\
<textarea name=\"markdown\" aria-label=\"Page Markdown\" rows=\"20\" cols=\"80\">{}</textarea><br>\
<button type=\"submit\">Save Note</button></form>",
            html_escape(tok),
            html_escape(rel_path),
            html_escape(blake3_hex),
            markdown.len(),
            html_escape(markdown)
        ));
    } else {
        body.push_str(&format!(
            "<p>Read-only view (Operator session required to save).</p><pre>{}</pre>",
            html_escape(markdown)
        ));
    }
    body.push_str("<p>Zero persistent browser storage (FF-185).</p>");
    ssr_shell("Outliner Editor", &body)
}

/// Renders the `0 B JS` SSR `/srs` spaced-repetition due queue (`DOCUMENT_CSP`, `FF-234`).
pub fn render_srs_page(cards: &[srx_proto::SrsCardEntry], due_total: u64) -> String {
    let mut body = format!(
        "<h1>SRS Review Queue</h1><p>Due total: {due_total} · Shown: {}</p><ul>",
        cards.len()
    );
    for card in cards {
        body.push_str(&format!(
            "<li><strong>{}</strong> ({}) — ease {} bp · interval {} d · {}</li>",
            html_escape(&card.slug),
            html_escape(&card.rel_path),
            card.ease_bp,
            card.interval_days,
            html_escape(&card.prompt_redacted)
        ));
    }
    if cards.is_empty() {
        body.push_str("<li>No cards due.</li>");
    }
    body.push_str("</ul>");
    ssr_shell("SRS Review", &body)
}

/// Renders the `0 B JS` interactive `/srs` queue with native `<details>` flip and rating forms.
pub fn render_srs_page_interactive(
    cards: &[srx_proto::SrsCardEntry],
    due_total: u64,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    let mut body = format!(
        "<h1>SRS Review Queue</h1><p>Due total: {due_total} · Shown: {}</p>",
        cards.len()
    );
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    body.push_str("<ul>");
    for card in cards {
        let answer = if card.answer_redacted.trim().is_empty() {
            "(no answer body)"
        } else {
            &card.answer_redacted
        };
        body.push_str(&format!(
            "<li><strong>{}</strong> ({}) — ease {} bp · interval {} d · {}<details><summary>Show Answer</summary><p>{}</p></details>",
            html_escape(&card.slug),
            html_escape(&card.rel_path),
            card.ease_bp,
            card.interval_days,
            html_escape(&card.prompt_redacted),
            html_escape(answer)
        ));
        if let Some(tok) = session_token
            && is_operator
        {
            body.push_str(&format!(
                "<form method=\"post\" action=\"/outliner/srs/review\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"block_id\" value=\"{}\">\
<button type=\"submit\" name=\"rating\" value=\"Again\">Again</button> \
<button type=\"submit\" name=\"rating\" value=\"Hard\">Hard</button> \
<button type=\"submit\" name=\"rating\" value=\"Good\">Good</button> \
<button type=\"submit\" name=\"rating\" value=\"Easy\">Easy</button></form>",
                html_escape(tok),
                card.block_id
            ));
        }
        body.push_str("</li>");
    }
    if cards.is_empty() {
        body.push_str("<li>No cards due.</li>");
    }
    body.push_str("</ul>");
    ssr_shell("SRS Review", &body)
}

/// Renders the `0 B JS` SSR `/graph` page with an escaped static SVG (`DOCUMENT_CSP`, `FF-235`).
pub fn render_graph_page(layout: &srx_proto::GraphForceLayoutResp) -> String {
    let svg = srx_kit::render_force_graph_svg(layout, 960, 640);
    let mut body = format!(
        "<h1>Knowledge Graph</h1><p>{} node(s) · {} edge(s) · {} iter(s) · rev {}</p>{svg}",
        layout.nodes.len(),
        layout.edges.len(),
        layout.iterations_run,
        layout.graph_rev
    );
    if !layout.nodes.is_empty() {
        body.push_str("<section><h2>Nodes</h2><ul>");
        for node in layout.nodes.iter().take(128) {
            body.push_str(&format!(
                "<li><a href=\"{}\">{}</a> <small>({})</small></li>",
                note_href(&node.slug),
                html_escape(&node.title),
                html_escape(&node.slug)
            ));
        }
        body.push_str("</ul></section>");
    }
    ssr_shell("Knowledge Graph", &body)
}

/// Renders the `0 B JS` SSR `/datalog` query form and escaped results (`DOCUMENT_CSP`).
pub fn render_datalog_page(
    query_expr: &str,
    resp: Option<&srx_proto::GraphDatalogQueryResp>,
) -> String {
    let mut body = format!(
        "<h1>Datalog Query</h1><form method=\"get\" action=\"/datalog\"><input type=\"text\" name=\"q\" aria-label=\"Datalog query\" value=\"{}\" placeholder=\"Datalog query\"><button type=\"submit\">Run Datalog</button></form>",
        html_escape(query_expr)
    );
    if let Some(r) = resp {
        body.push_str(&format!(
            "<p>Total: {} · rev {} · strata {} · joins {} · depth {}</p>",
            r.total_count, r.graph_rev, r.strata_used, r.joins_used, r.recursive_depth
        ));
        if let Some(diag) = &r.diagnostic {
            body.push_str(&format!(
                "<p role=\"alert\">[{}] {}</p>",
                html_escape(&diag.code),
                html_escape(&diag.message)
            ));
        }
        body.push_str("<ul>");
        for row in &r.rows {
            let state = row.task_state.as_deref().unwrap_or("NOTE");
            body.push_str(&format!(
                "<li><strong>{}</strong> · <a href=\"{}\">{}</a> — {}</li>",
                html_escape(state),
                note_href(&row.slug),
                html_escape(&row.slug),
                html_escape(&row.body_redacted)
            ));
        }
        if r.rows.is_empty() {
            body.push_str("<li>No matching rows.</li>");
        }
        body.push_str("</ul>");
    } else if !query_expr.trim().is_empty() {
        body.push_str(
            "<p>Query accepted. Connect an authenticated API session to execute against srxd.</p>",
        );
    } else {
        body.push_str("<p>Enter a Datalog query expression above (0 B browser storage).</p>");
    }
    ssr_shell("Datalog Query", &body)
}

/// Renders the `0 B JS` SSR `/whiteboard` viewer with an escaped static SVG (`DOCUMENT_CSP`).
pub fn render_whiteboard_page(
    slug: &str,
    doc: Option<&srx_kit::WhiteboardDocument>,
    exists: bool,
    blake3_hex: &str,
) -> String {
    render_whiteboard_page_interactive(slug, doc, exists, blake3_hex, None, None, false)
}

/// Renders the `0 B JS` interactive `/whiteboard` page with add/remove forms for Operators.
pub fn render_whiteboard_page_interactive(
    slug: &str,
    doc: Option<&srx_kit::WhiteboardDocument>,
    exists: bool,
    blake3_hex: &str,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    let mut body = format!(
        "<h1>Whiteboard: {}</h1><form method=\"get\" action=\"/whiteboard\"><input type=\"text\" name=\"slug\" aria-label=\"Whiteboard slug\" value=\"{}\" placeholder=\"whiteboard slug\"><button type=\"submit\">Load Board</button></form>",
        html_escape(slug),
        html_escape(slug)
    );
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    if let Some(tok) = session_token
        && is_operator
    {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/whiteboard/add\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"slug\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<select name=\"kind\" aria-label=\"Shape kind\"><option value=\"rect\">rect</option><option value=\"text\">text</option><option value=\"page_embed\">page_embed</option><option value=\"block_embed\">block_embed</option></select>\
<input type=\"text\" name=\"label\" aria-label=\"Shape label\" placeholder=\"Shape label\">\
<input type=\"text\" name=\"target\" aria-label=\"Shape target\" placeholder=\"Optional target\">\
<button type=\"submit\">Add Shape</button></form>",
            html_escape(tok),
            html_escape(slug),
            html_escape(blake3_hex)
        ));
    }
    if exists && let Some(wb) = doc {
        body.push_str(&format!(
            "<p>{} · {} shape(s) · blake3 {}</p>",
            html_escape(&wb.title),
            wb.shapes.len(),
            html_escape(blake3_hex)
        ));
        let mut svg = String::from(
            "<svg xmlns=\"http://www.w3.org/2000/svg\" viewBox=\"0 0 960 540\" width=\"960\" height=\"540\" role=\"img\">",
        );
        let mut rows = String::from("<ul>");
        for shape in &wb.shapes {
            let x = (u32::from(shape.x_bp) * 960) / 10_000;
            let y = (u32::from(shape.y_bp) * 540) / 10_000;
            let w = ((u32::from(shape.w_bp) * 960) / 10_000).max(20);
            let h = ((u32::from(shape.h_bp) * 540) / 10_000).max(16);
            svg.push_str(&format!(
                "<g data-id=\"{}\"><rect x=\"{x}\" y=\"{y}\" width=\"{w}\" height=\"{h}\" fill=\"none\" stroke=\"currentColor\" /><text x=\"{}\" y=\"{}\">{}</text></g>",
                html_escape(&shape.id),
                x.saturating_add(6),
                y.saturating_add(16),
                html_escape(&shape.label)
            ));
            rows.push_str(&format!(
                "<li><strong>{}</strong> [{}] ({}, {}) — {}",
                html_escape(&shape.id),
                html_escape(shape.kind.as_str()),
                shape.x_bp,
                shape.y_bp,
                html_escape(&shape.label)
            ));
            if let Some(tok) = session_token
                && is_operator
            {
                rows.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/whiteboard/remove\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"slug\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"shape_id\" value=\"{}\">\
<button type=\"submit\">Remove</button></form>",
                    html_escape(tok),
                    html_escape(slug),
                    html_escape(blake3_hex),
                    html_escape(&shape.id)
                ));
            }
            rows.push_str("</li>");
        }
        svg.push_str("</svg>");
        rows.push_str("</ul>");
        body.push_str(&svg);
        body.push_str(&rows);
    } else {
        body.push_str("<p>No whiteboard loaded (whiteboards/&lt;slug&gt;.srx-board.yaml).</p>");
    }
    ssr_shell("Whiteboard", &body)
}

/// Renders the `0 B JS` SSR `/pdf` sidecar annotation viewer (`DOCUMENT_CSP`).
pub fn render_pdf_notes_page(
    stem: &str,
    sidecar: Option<&srx_kit::PdfAnnotationSidecar>,
    exists: bool,
    blake3_hex: &str,
) -> String {
    render_pdf_notes_page_interactive(stem, sidecar, exists, blake3_hex, None, None, false)
}

/// Renders the `0 B JS` interactive `/pdf` sidecar viewer with add/remove forms for Operators.
pub fn render_pdf_notes_page_interactive(
    stem: &str,
    sidecar: Option<&srx_kit::PdfAnnotationSidecar>,
    exists: bool,
    blake3_hex: &str,
    session_token: Option<&str>,
    notice: Option<&str>,
    is_operator: bool,
) -> String {
    let mut body = format!(
        "<h1>PDF Notes: {}</h1><p>Source PDF read-only (annotations stored in sidecar YAML).</p><form method=\"get\" action=\"/pdf\"><input type=\"text\" name=\"stem\" aria-label=\"PDF name\" value=\"{}\" placeholder=\"pdf stem\"><button type=\"submit\">Load PDF Notes</button></form>",
        html_escape(stem),
        html_escape(stem)
    );
    if let Some(msg) = notice {
        body.push_str(&format!("<p role=\"status\">{}</p>", html_escape(msg)));
    }
    if let Some(tok) = session_token
        && is_operator
    {
        body.push_str(&format!(
            "<form method=\"post\" action=\"/outliner/pdf/add\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"stem\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"number\" name=\"page\" aria-label=\"PDF page\" value=\"1\" min=\"1\">\
<select name=\"kind\" aria-label=\"Annotation kind\"><option value=\"highlight\">highlight</option><option value=\"sticky_note\">sticky_note</option><option value=\"ink_stroke\">ink_stroke</option></select>\
<input type=\"text\" name=\"note\" aria-label=\"Annotation note\" placeholder=\"Annotation note\">\
<button type=\"submit\">Add Annotation</button></form>",
            html_escape(tok),
            html_escape(stem),
            html_escape(blake3_hex)
        ));
    }
    if exists && let Some(sc) = sidecar {
        body.push_str(&format!(
            "<p>{} annotation(s) · blake3 {}</p><ul>",
            sc.annotations.len(),
            html_escape(blake3_hex)
        ));
        for a in &sc.annotations {
            body.push_str(&format!(
                "<li><strong>{}</strong> p{} [{}] — {}",
                html_escape(&a.id),
                a.page,
                html_escape(a.kind.as_str()),
                html_escape(&a.note_redacted)
            ));
            if let Some(tok) = session_token
                && is_operator
            {
                body.push_str(&format!(
                    " <form method=\"post\" action=\"/outliner/pdf/remove\">\
<input type=\"hidden\" name=\"session_token\" value=\"{}\">\
<input type=\"hidden\" name=\"stem\" value=\"{}\">\
<input type=\"hidden\" name=\"expected_blake3\" value=\"{}\">\
<input type=\"hidden\" name=\"annot_id\" value=\"{}\">\
<button type=\"submit\">Remove</button></form>",
                    html_escape(tok),
                    html_escape(stem),
                    html_escape(blake3_hex),
                    html_escape(&a.id)
                ));
            }
            body.push_str("</li>");
        }
        body.push_str("</ul>");
    } else {
        body.push_str("<p>No PDF annotation sidecar loaded.</p>");
    }
    ssr_shell("PDF Notes", &body)
}

/// Validates a sandboxed Outliner media asset (`<= 10 MiB`, no `.svg`/`.svgz`, safe vault path).
///
/// Returns the verified MIME type suitable for serving with `Content-Security-Policy: sandbox`
/// and `X-Content-Type-Options: nosniff`.
pub fn validate_web_outliner_asset(rel_path: &str, bytes: &[u8]) -> Result<&'static str, WebError> {
    if !srx_policy::is_safe_vault_rel_path(rel_path) {
        return Err(WebError::Forbidden(
            "Unsafe vault asset path rejected.".to_owned(),
        ));
    }
    let lower = rel_path.trim().to_ascii_lowercase();
    if lower.ends_with(".svg") || lower.ends_with(".svgz") {
        return Err(WebError::BadRequest(
            "SVG embeds are disabled in v0.1.0 outliner.".to_owned(),
        ));
    }
    let expected = if lower.ends_with(".png") {
        "image/png"
    } else if lower.ends_with(".jpg") || lower.ends_with(".jpeg") {
        "image/jpeg"
    } else if lower.ends_with(".webp") {
        "image/webp"
    } else {
        return Err(WebError::BadRequest(
            "Unsupported outliner asset extension.".to_owned(),
        ));
    };
    if bytes.len() > MAX_WEB_OUTLINER_ASSET_BYTES {
        return Err(WebError::BadRequest(
            "Asset exceeds 10 MiB limit.".to_owned(),
        ));
    }
    let head = String::from_utf8_lossy(&bytes[..bytes.len().min(4096)]).to_ascii_lowercase();
    if head.contains("<svg")
        || head.contains("<!doctype")
        || head.contains("<html")
        || head.contains("<script")
    {
        return Err(WebError::BadRequest(
            "SVG or HTML payloads are disabled in v0.1.0 outliner.".to_owned(),
        ));
    }
    let actual = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Some("image/png")
    } else if bytes.starts_with(&[0xFF, 0xD8, 0xFF]) {
        Some("image/jpeg")
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        Some("image/webp")
    } else {
        None
    };
    if actual == Some(expected) {
        Ok(expected)
    } else {
        Err(WebError::BadRequest(
            "Unsupported outliner asset format.".to_owned(),
        ))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use srx_proto::{GraphPageSummary, GraphQueryRow, TrustRank};

    fn assert_zero_js_zero_storage(html: &str) {
        let lower = html.to_ascii_lowercase();
        assert!(!lower.contains("<script"), "SSR must emit zero <script>");
        assert!(!lower.contains("localstorage"));
        assert!(!lower.contains("indexeddb"));
        assert!(!lower.contains("serviceworker"));
    }

    #[test]
    fn ssr_pages_escape_markup_and_emit_zero_js_or_storage() {
        let pages = GraphPageListResp {
            graph_rev: 3,
            pages: vec![GraphPageSummary {
                slug: "xss".to_owned(),
                title: "<script>alert(1)</script>".to_owned(),
                namespace: None,
                grammar: 0,
                rel_path: "pages/xss.md".to_owned(),
                trust_rank: TrustRank::RepoUnverified,
                blake3: [0u8; 32],
            }],
            next_cursor: None,
            has_more: false,
            cas_overflow_digest: None,
        };
        let notes = render_notes_page(&pages, None);
        assert_zero_js_zero_storage(&notes);
        assert!(notes.contains("href=\"/assets/app.css\""));
        assert!(notes.contains("href=\"/assets/theme/sharbh/dark/std.css\""));
        assert!(notes.contains("&lt;script&gt;alert(1)&lt;/script&gt;"));
        // Placeholder-only fields carry an accessible name.
        assert!(notes.contains("name=\"q\" aria-label=\"Filter notes\""));
        assert!(notes.contains("name=\"path\" aria-label=\"Page path\""));

        let journal = render_journal_page("journals/today.md", "- <img src=x onerror=1>", None);
        assert_zero_js_zero_storage(&journal);
        assert!(journal.contains("&lt;img src=x onerror=1&gt;"));

        let agenda = render_agenda_page(&GraphQueryResp {
            graph_rev: 1,
            rows: vec![GraphQueryRow {
                slug: "daily".to_owned(),
                rel_path: "journals/today.md".to_owned(),
                ord: 0,
                body_redacted: "Ship <b>web</b>".to_owned(),
                task_state: Some("TODO".to_owned()),
                priority: Some(1),
                due_ns: None,
                trust_rank: TrustRank::OperatorSigned,
            }],
            next_cursor: None,
            has_more: false,
            cas_overflow_digest: None,
            diagnostic: None,
        });
        assert_zero_js_zero_storage(&agenda);
        assert!(agenda.contains("Ship &lt;b&gt;web&lt;/b&gt;"));
        assert!(agenda.contains("name=\"q\" aria-label=\"Agenda query\""));

        let neighbors = render_neighbors_page(&NeighborTreeModel {
            center_slug: "alpha".to_owned(),
            max_depth: 1,
            nodes: Vec::new(),
            edges: Vec::new(),
            truncated: false,
        });
        assert_zero_js_zero_storage(&neighbors);

        let island = render_outliner_island_page("journals/today.md");
        assert_zero_js_zero_storage(&island);
    }

    #[test]
    fn asset_guard_rejects_svg_traversal_and_accepts_png() {
        assert!(validate_web_outliner_asset("../escape.png", b"\x89PNG\r\n\x1a\n").is_err());
        assert!(validate_web_outliner_asset("assets/a.svg", b"<svg></svg>").is_err());
        assert!(validate_web_outliner_asset("assets/a.png", b"<svg xmlns='x'/>").is_err());
        assert!(validate_web_outliner_asset("assets/evil.html", b"\x89PNG\r\n\x1a\n\x00").is_err());
        assert!(validate_web_outliner_asset("assets/a.jpg", b"\x89PNG\r\n\x1a\n\x00").is_err());
        assert!(validate_web_outliner_asset("assets/a.jpg", &[0xFF, 0xD8, 0x00]).is_err());
        let mut padded_svg = b"<!-- ".to_vec();
        padded_svg.extend(std::iter::repeat_n(b'x', 80));
        padded_svg.extend_from_slice(b" --><svg/>");
        assert!(validate_web_outliner_asset("assets/pad.png", &padded_svg).is_err());
        assert_eq!(
            validate_web_outliner_asset("assets/ok.png", b"\x89PNG\r\n\x1a\n\x00").ok(),
            Some("image/png")
        );
        assert_eq!(
            validate_web_outliner_asset("assets/ok.jpg", &[0xFF, 0xD8, 0xFF, 0xE0]).ok(),
            Some("image/jpeg")
        );
        assert_eq!(
            validate_web_outliner_asset("assets/ok.webp", b"RIFF\x00\x00\x00\x00WEBP").ok(),
            Some("image/webp")
        );
    }

    #[test]
    fn notes_page_percent_encodes_query_and_strips_bidi_and_tag_chars() {
        let pages = GraphPageListResp {
            graph_rev: 1,
            pages: vec![GraphPageSummary {
                slug: "q".to_owned(),
                title: "Safe\u{202E}\u{E0041}Title".to_owned(),
                namespace: None,
                grammar: 0,
                rel_path: "pages/a&b#c?d.md".to_owned(),
                trust_rank: TrustRank::RepoUnverified,
                blake3: [0u8; 32],
            }],
            next_cursor: None,
            has_more: false,
            cas_overflow_digest: None,
        };
        let html = render_notes_page(&pages, None);
        assert!(html.contains("href=\"/journal?path=pages/a%26b%23c%3Fd.md\""));
        assert!(!html.contains('\u{202E}'));
        assert!(!html.contains('\u{E0041}'));
        assert!(html.contains("SafeTitle"));
    }

    #[test]
    fn srs_and_graph_ssr_pages_escape_untrusted_text_and_emit_zero_js() {
        let cards = vec![srx_proto::SrsCardEntry {
            block_id: 7,
            slug: "<script>bad</script>".to_owned(),
            rel_path: "pages/card.md".to_owned(),
            ord: 0,
            prompt_redacted: "Q & A".to_owned(),
            answer_redacted: String::new(),
            ease_bp: 2500,
            interval_days: 1,
            repetitions: 0,
            lapses: 0,
            due_epoch_s: 1_700_000_000,
            last_rating: None,
        }];
        let srs_html = render_srs_page(&cards, 1);
        assert!(!srs_html.contains("<script>"));
        assert!(srs_html.contains("&lt;script&gt;bad&lt;/script&gt;"));
        assert!(srs_html.contains("Q &amp; A"));

        let layout = srx_proto::GraphForceLayoutResp {
            graph_rev: 2,
            iterations_run: 10,
            truncated: false,
            nodes: vec![srx_proto::GraphLayoutNode {
                slug: "n1".to_owned(),
                title: "<img onerror=1>".to_owned(),
                grammar: 1,
                degree: 1,
                x_bp: 5000,
                y_bp: 5000,
            }],
            edges: Vec::new(),
        };
        let graph_html = render_graph_page(&layout);
        assert!(graph_html.contains("<svg "));
        assert!(!graph_html.contains("<script"));
        assert!(!graph_html.contains("<img onerror"));
        assert!(graph_html.contains("&lt;img onerror=1&gt;"));
    }

    #[test]
    fn datalog_whiteboard_and_pdf_ssr_pages_escape_xss_and_emit_zero_js() {
        let dl = render_datalog_page(
            "<script>x()</script>",
            Some(&srx_proto::GraphDatalogQueryResp {
                graph_rev: 2,
                preset: srx_proto::DatalogResultPreset::Compact,
                strata_used: 1,
                joins_used: 1,
                recursive_depth: 0,
                rows: vec![srx_proto::GraphQueryRow {
                    slug: "<b>s</b>".to_owned(),
                    rel_path: "pages/s.md".to_owned(),
                    ord: 0,
                    body_redacted: "<img onerror=1>".to_owned(),
                    task_state: Some("TODO".to_owned()),
                    priority: None,
                    due_ns: None,
                    trust_rank: TrustRank::RepoUnverified,
                }],
                total_count: 1,
                next_cursor: None,
                has_more: false,
                cas_overflow_digest: None,
                diagnostic: None,
            }),
        );
        assert_zero_js_zero_storage(&dl);
        assert!(dl.contains("action=\"/datalog\""));
        assert!(dl.contains("&lt;script&gt;x()&lt;/script&gt;"));
        assert!(dl.contains("&lt;img onerror=1&gt;"));

        let wb = render_whiteboard_page(
            "arch",
            Some(&srx_kit::WhiteboardDocument {
                version: 1,
                title: "<script>wb</script>".to_owned(),
                shapes: vec![srx_kit::WhiteboardShape {
                    id: "s1".to_owned(),
                    kind: srx_kit::WhiteboardShapeKind::Rect,
                    x_bp: 1000,
                    y_bp: 1000,
                    w_bp: 2000,
                    h_bp: 1000,
                    label: "<img src=x onerror=1>".to_owned(),
                    target: String::new(),
                    from_id: None,
                    to_id: None,
                    color: None,
                }],
            }),
            true,
            "abcd",
        );
        assert_zero_js_zero_storage(&wb);
        assert!(wb.contains("<svg "));
        assert!(wb.contains("&lt;script&gt;wb&lt;/script&gt;"));
        assert!(wb.contains("&lt;img src=x onerror=1&gt;"));

        let pdf = render_pdf_notes_page(
            "paper",
            Some(&srx_kit::PdfAnnotationSidecar {
                version: 1,
                pdf_stem: "paper".to_owned(),
                annotations: vec![srx_kit::PdfAnnotation {
                    id: "a1".to_owned(),
                    page: 3,
                    kind: srx_kit::PdfAnnotKind::Highlight,
                    x_bp: 500,
                    y_bp: 500,
                    w_bp: 1000,
                    h_bp: 400,
                    color: "#f5c542".to_owned(),
                    note_redacted: "<script>p</script>".to_owned(),
                    quote_redacted: None,
                    block_uuid: None,
                }],
            }),
            true,
            "ef01",
        );
        assert_zero_js_zero_storage(&pdf);
        assert!(pdf.contains("Source PDF read-only"));
        assert!(pdf.contains("&lt;script&gt;p&lt;/script&gt;"));
    }

    #[test]
    fn dated_journal_nav_favorites_filter_and_clickable_links_emit_zero_js() {
        assert_eq!(
            shift_journal_rel_path_in_place("journals/2024_02_28.md", 1).as_deref(),
            Some("journals/2024_02_29.md")
        );
        assert_eq!(
            shift_journal_rel_path_in_place("daily/2026_12_31.org", 1).as_deref(),
            Some("daily/2027_01_01.org")
        );
        let j = render_journal_page_interactive(
            "journals/2026_12_28.md",
            "- Hello",
            Some(&GraphBacklinksResp {
                graph_rev: 1,
                hits: vec![srx_proto::GraphBacklinkHit {
                    src_slug: "arch".to_owned(),
                    src_rel_path: "pages/arch.md".to_owned(),
                    ord: 0,
                    explicit_uuid: None,
                    linked: true,
                    snippet_redacted: "Ref".to_owned(),
                    trust_rank: TrustRank::RepoUnverified,
                }],
                next_cursor: None,
                has_more: false,
                cas_overflow_digest: None,
            }),
            Some("tok"),
            None,
            true,
        );
        assert_zero_js_zero_storage(&j);
        assert!(j.contains("journals/2026_12_27.md"));
        assert!(j.contains("journals/2026_12_29.md"));

        let empty_list = GraphPageListResp {
            graph_rev: 1,
            pages: Vec::new(),
            next_cursor: None,
            has_more: false,
            cas_overflow_digest: None,
        };
        let notes_op =
            render_notes_page_full(&empty_list, None, "", "", &[], None, Some("op-tok"), true);
        assert_zero_js_zero_storage(&notes_op);
        assert!(notes_op.contains("action=\"/outliner/page/create\""));
        let notes_obs =
            render_notes_page_full(&empty_list, None, "", "", &[], None, Some("obs-tok"), false);
        assert_zero_js_zero_storage(&notes_obs);
        assert!(!notes_obs.contains("action=\"/outliner/page/create\""));
        assert!(j.contains("/outliner?path=journals/2026_12_28.md"));
        assert!(j.contains("href=\"/notes/arch\""));

        let notes = render_notes_page_filtered(
            &GraphPageListResp {
                graph_rev: 1,
                pages: vec![
                    GraphPageSummary {
                        slug: "arch".to_owned(),
                        title: "Architecture".to_owned(),
                        namespace: None,
                        grammar: 0,
                        rel_path: "pages/arch.md".to_owned(),
                        trust_rank: TrustRank::RepoUnverified,
                        blake3: [0u8; 32],
                    },
                    GraphPageSummary {
                        slug: "road".to_owned(),
                        title: "Roadmap".to_owned(),
                        namespace: None,
                        grammar: 0,
                        rel_path: "pages/road.md".to_owned(),
                        trust_rank: TrustRank::RepoUnverified,
                        blake3: [0u8; 32],
                    },
                ],
                next_cursor: None,
                has_more: false,
                cas_overflow_digest: None,
            },
            None,
            "arch",
            "",
            &["Roadmap".to_owned()],
        );
        assert_zero_js_zero_storage(&notes);
        assert!(notes.contains("Favorites"));
        assert!(notes.contains("href=\"/notes/arch\""));
        assert!(notes.contains("href=\"/outliner?path=pages/arch.md\""));
        assert!(!notes.contains("href=\"/outliner?path=pages/road.md\""));
    }

    #[test]
    fn rich_blocks_render_wikilinks_tags_safe_urls_and_operator_task_toggles() {
        let md = "alias:: mvp\n- TODO Review [[Arch]] #core SCHEDULED: <2026-12-28 Mon> javascript:alert(1) https://sharbh.dev [Sharbh Docs](https://sharbh.dev) [bad](javascript:alert(1))\n  collapsed:: true\n  - Child note\n- Open parent\n  - Open child\n";
        let op_html = render_journal_page_interactive(
            "journals/2026_12_28.md",
            md,
            None,
            Some("op-tok"),
            None,
            true,
        );
        assert_zero_js_zero_storage(&op_html);
        assert!(op_html.contains("<dl class=\"page-props\">"));
        assert!(op_html.contains("<dt>alias</dt><dd>mvp"));
        assert!(op_html.contains("action=\"/outliner/page/property\""));
        assert!(op_html.contains("Set Page Prop"));
        assert!(op_html.contains("data-collapsed=\"true\""));
        assert!(op_html.contains("(+1 hidden)"));
        assert!(op_html.contains("action=\"/outliner/block/collapse\""));
        assert!(op_html.contains("action=\"/outliner/block/plan\""));
        assert!(op_html.contains("action=\"/outliner/block/property\""));
        let math_html = render_outliner_blocks_html(
            "pages/math.md",
            "- Inline $x^2$ and $$E=mc^2$$\n",
            "00",
            Some("obs-tok"),
            false,
        );
        assert_zero_js_zero_storage(&math_html);
        assert!(math_html.contains("<code class=\"math-inline\">x^2</code>"));
        assert!(math_html.contains("<pre class=\"math-display\"><code>E=mc^2</code></pre>"));
        assert!(!math_html.contains("action=\"/outliner/page/property\""));
        let obs_html = render_journal_page_interactive(
            "journals/2026_12_28.md",
            "- #+BEGIN_TIP\n  Pure Rust\n  #+END_TIP\n",
            None,
            Some("obs-tok"),
            None,
            false,
        );
        assert_zero_js_zero_storage(&obs_html);
        assert!(obs_html.contains(
            "<aside class=\"callout callout-tip\"><strong>TIP</strong> Pure Rust</aside>"
        ));
        assert!(!obs_html.contains("action=\"/outliner/block/plan\""));
        assert!(!obs_html.contains("action=\"/outliner/block/property\""));
        let blocks_only =
            render_outliner_blocks_html("journals/2026_12_28.md", md, "00", Some("op-tok"), true);
        assert!(!blocks_only.contains("Child note"));
        assert!(blocks_only.contains("(+1 hidden)"));
        assert!(op_html.contains("due 2026-12-28"));
        assert!(op_html.contains("href=\"/notes/arch\""));
        assert!(op_html.contains("href=\"/agenda?q=%28tag%20core%29\""));
        assert!(op_html.contains("href=\"https://sharbh.dev\""));
        assert!(op_html.contains(
            "<a href=\"https://sharbh.dev\" rel=\"noreferrer noopener\">Sharbh Docs</a>"
        ));
        assert!(!op_html.contains("href=\"javascript:"));
        assert!(op_html.contains("action=\"/outliner/task/toggle\""));
        assert!(op_html.contains("action=\"/outliner/priority/cycle\""));
        assert!(op_html.contains("action=\"/outliner/block/clock\""));
        assert!(op_html.contains("action=\"/outliner/block/uuid\""));
        assert!(op_html.contains("action=\"/outliner/block/indent\""));
        let clocked_md = "- Work\n  :LOGBOOK:\n  CLOCK: [2026-12-28 Mon 10:00:00]\n  :END:\n";
        let clocked_html =
            render_outliner_blocks_html("pages/c.md", clocked_md, "00", Some("op-tok"), true);
        assert!(clocked_html.contains("clock-badge"));
        assert!(clocked_html.contains("⏱ running"));
        assert!(op_html.contains("action=\"/outliner/block/outdent\""));
        assert!(op_html.contains("action=\"/outliner/block/move\""));
        assert!(op_html.contains("action=\"/outliner/block/edit\""));
        assert!(op_html.contains("action=\"/outliner/block/delete\""));
        assert!(op_html.contains("Raw Markdown"));

        let backlinks = GraphBacklinksResp {
            graph_rev: 1,
            hits: vec![
                srx_proto::GraphBacklinkHit {
                    src_slug: "linked_src".to_owned(),
                    src_rel_path: "pages/linked_src.md".to_owned(),
                    ord: 0,
                    explicit_uuid: None,
                    snippet_redacted: "See [[arch]]".to_owned(),
                    linked: true,
                    trust_rank: srx_proto::TrustRank::OperatorSigned,
                },
                srx_proto::GraphBacklinkHit {
                    src_slug: "unlinked_src".to_owned(),
                    src_rel_path: "pages/unlinked_src.md".to_owned(),
                    ord: 1,
                    explicit_uuid: None,
                    snippet_redacted: "Mentions arch".to_owned(),
                    linked: false,
                    trust_rank: srx_proto::TrustRank::OperatorSigned,
                },
            ],
            next_cursor: None,
            has_more: false,
            cas_overflow_digest: None,
        };
        let bl_op = render_journal_page_interactive(
            "pages/arch.md",
            "- Architecture\n",
            Some(&backlinks),
            Some("op-tok"),
            None,
            true,
        );
        assert_zero_js_zero_storage(&bl_op);
        assert_eq!(
            bl_op.matches("action=\"/outliner/mention/link\"").count(),
            1
        );
        assert!(bl_op.contains("value=\"pages/unlinked_src.md\""));
        assert!(!bl_op.contains("value=\"pages/linked_src.md\""));

        let bl_obs = render_journal_page_interactive(
            "pages/arch.md",
            "- Architecture\n",
            Some(&backlinks),
            Some("obs-tok"),
            None,
            false,
        );
        assert_zero_js_zero_storage(&bl_obs);
        assert!(!bl_obs.contains("action=\"/outliner/mention/link\""));

        let obs_html = render_journal_page_interactive(
            "journals/2026_12_28.md",
            md,
            None,
            Some("obs-tok"),
            None,
            false,
        );
        assert_zero_js_zero_storage(&obs_html);
        assert!(obs_html.contains("<dl class=\"page-props\">"));
        assert!(obs_html.contains("data-collapsed=\"true\""));
        assert!(obs_html.contains("(+1 hidden)"));
        assert!(!obs_html.contains("action=\"/outliner/block/collapse\""));
        assert!(obs_html.contains("due 2026-12-28"));
        assert!(!obs_html.contains("action=\"/outliner/task/toggle\""));
        assert!(!obs_html.contains("action=\"/outliner/priority/cycle\""));
        assert!(!obs_html.contains("action=\"/outliner/block/indent\""));
        assert!(!obs_html.contains("action=\"/outliner/block/outdent\""));
        assert!(!obs_html.contains("action=\"/outliner/block/move\""));
        assert!(!obs_html.contains("action=\"/outliner/block/edit\""));
        assert!(!obs_html.contains("action=\"/outliner/block/delete\""));
    }

    #[test]
    fn template_selector_escapes_names_and_is_operator_only_zero_js() {
        let tpls = vec!["standup".to_owned(), "<script>evil</script>".to_owned()];
        let op_html = render_journal_page_with_templates(
            "journals/2026_12_28.md",
            "- Entry\n",
            None,
            Some("tok"),
            None,
            true,
            &tpls,
        );
        assert_zero_js_zero_storage(&op_html);
        assert!(op_html.contains("action=\"/outliner/template/apply\""));
        assert!(op_html.contains("<option value=\"standup\">standup</option>"));
        assert!(op_html.contains("&lt;script&gt;evil&lt;/script&gt;"));

        let obs_html = render_journal_page_with_templates(
            "journals/2026_12_28.md",
            "- Entry\n",
            None,
            Some("obs"),
            None,
            false,
            &tpls,
        );
        assert_zero_js_zero_storage(&obs_html);
        assert!(!obs_html.contains("action=\"/outliner/template/apply\""));
    }

    #[test]
    fn web_favorite_toggle_persists_and_renders_home_and_star_form() {
        let dir = std::env::temp_dir().join(format!("srx-web-fav-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let _ = std::fs::create_dir_all(dir.join(".srx"));
        let _ = std::fs::write(
            dir.join(".srx/logseq.toml"),
            "[outliner]\ndefault_home = \"Home\"\npreferred_workflow = \"now\"\n",
        );

        let added =
            toggle_web_vault_favorite(&dir, "arch").unwrap_or_else(|e| panic!("toggle add: {e}"));
        assert!(added);
        let settings = read_web_vault_settings(&dir);
        assert_eq!(settings.default_home.as_deref(), Some("Home"));
        assert!(settings.preferred_workflow_later);
        assert_eq!(settings.favorites, vec!["arch".to_owned()]);

        let notes = render_notes_page_with_home(
            &GraphPageListResp {
                graph_rev: 1,
                pages: Vec::new(),
                next_cursor: None,
                has_more: false,
                cas_overflow_digest: None,
            },
            None,
            "",
            "",
            &settings.favorites,
            settings.default_home.as_deref(),
        );
        assert_zero_js_zero_storage(&notes);
        assert!(notes.contains("href=\"/notes/home\""));
        assert!(notes.contains("Home"));

        let starred = render_journal_page_full(
            "pages/arch.md",
            "- Arch\n",
            None,
            Some("op-tok"),
            None,
            true,
            &[],
            true,
        );
        assert_zero_js_zero_storage(&starred);
        assert!(starred.contains("action=\"/outliner/favorite/toggle\""));
        assert!(starred.contains("action=\"/outliner/page/rename\""));
        assert!(starred.contains("★ Unfavorite"));

        let starred_obs = render_journal_page_full(
            "pages/arch.md",
            "- Arch\n",
            None,
            Some("obs-tok"),
            None,
            false,
            &[],
            true,
        );
        assert_zero_js_zero_storage(&starred_obs);
        assert!(!starred_obs.contains("action=\"/outliner/page/rename\""));

        let journal_op = render_journal_page_full(
            "journals/2026_12_29.md",
            "- Today\n",
            None,
            Some("op-tok"),
            None,
            true,
            &[],
            false,
        );
        assert_zero_js_zero_storage(&journal_op);
        assert!(!journal_op.contains("action=\"/outliner/page/rename\""));

        let removed = toggle_web_vault_favorite(&dir, "arch")
            .unwrap_or_else(|e| panic!("toggle remove: {e}"));
        assert!(!removed);
        assert!(read_web_vault_settings(&dir).favorites.is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn adr0034_outliner_html_escape_strips_fillers_and_separators() {
        assert_eq!(
            html_escape("a\u{180E}\u{2028}\u{3164}\u{FFA0}\u{FFF9}\u{E0061}\n\tb"),
            "a\n\tb"
        );
    }

    #[test]
    fn web_outliner_settings_update_persists_and_renders_zero_js_operator_form() {
        let dir = std::env::temp_dir().join(format!(
            "srx-web-settings-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::create_dir_all(dir.join(".srx"));
        let _ = std::fs::write(
            dir.join(".srx/logseq.toml"),
            "[outliner]\nfavorites = [\"arch\"]\n",
        );
        assert!(
            update_web_vault_settings(
                &dir,
                &WebVaultSettingsPatch {
                    preferred_format: Some("asciidoc".to_owned()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            update_web_vault_settings(
                &dir,
                &WebVaultSettingsPatch {
                    default_home: Some(Some("ghp_123456789012345678901234567890123456".to_owned())),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let split_secret = format!(
            "{}{}\u{200b}{}",
            "ghp", "_", "123456789012345678901234567890123456"
        );
        for bad_home in [
            split_secret.as_str(),
            "Home\", evil = \"1",
            "Home#c",
            "Home\u{202e}",
            "-flag",
        ] {
            assert!(
                update_web_vault_settings(
                    &dir,
                    &WebVaultSettingsPatch {
                        default_home: Some(Some(bad_home.to_owned())),
                        ..Default::default()
                    }
                )
                .is_err(),
                "expected rejection for default_home={bad_home:?}"
            );
        }
        assert!(
            update_web_vault_settings(
                &dir,
                &WebVaultSettingsPatch {
                    preferred_format: Some("\norg".to_owned()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        for bad_dir in ["CON", "nul", "\npages", "pages\u{200b}"] {
            assert!(
                update_web_vault_settings(
                    &dir,
                    &WebVaultSettingsPatch {
                        pages_dir: Some(bad_dir.to_owned()),
                        ..Default::default()
                    }
                )
                .is_err()
            );
        }
        assert!(
            update_web_vault_settings(
                &dir,
                &WebVaultSettingsPatch {
                    pages_dir: Some("notes".to_owned()),
                    journals_dir: Some("Notes".to_owned()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        assert!(
            update_web_vault_settings(
                &dir,
                &WebVaultSettingsPatch {
                    pages_dir: Some("journals".to_owned()),
                    ..Default::default()
                }
            )
            .is_err()
        );
        let poisoned_dir = dir.join("poisoned");
        let _ = std::fs::create_dir_all(poisoned_dir.join(".srx"));
        let _ = std::fs::write(
            poisoned_dir.join(".srx/logseq.toml"),
            "[outliner]\npreferred_format = \"rst\"\npages_directory = \"CON\"\njournals_directory = \"same\"\n",
        );
        let ps = read_web_vault_settings(&poisoned_dir);
        assert_eq!(ps.preferred_format, "markdown");
        assert_eq!(ps.pages_dir, "pages");
        assert_eq!(ps.journals_dir, "same");
        let _ = std::fs::write(
            poisoned_dir.join(".srx/logseq.toml"),
            "[outliner]\npages_directory = \"same\"\njournals_directory = \"Same\"\n",
        );
        let ps2 = read_web_vault_settings(&poisoned_dir);
        assert_eq!(ps2.pages_dir, "pages");
        assert_eq!(ps2.journals_dir, "journals");
        let updated = update_web_vault_settings(
            &dir,
            &WebVaultSettingsPatch {
                preferred_format: Some("org".to_owned()),
                preferred_workflow: Some("now".to_owned()),
                default_home: Some(Some("Dashboard".to_owned())),
                pages_dir: Some("notes".to_owned()),
                journals_dir: Some("daily".to_owned()),
            },
        )
        .unwrap_or_else(|e| panic!("update settings: {e}"));
        assert_eq!(updated.preferred_format, "org");
        assert!(updated.preferred_workflow_later);
        assert_eq!(updated.default_home.as_deref(), Some("Dashboard"));
        assert_eq!(updated.pages_dir, "notes");
        assert_eq!(updated.journals_dir, "daily");
        assert_eq!(updated.favorites, vec!["arch".to_owned()]);

        let op = render_outliner_settings_page(&updated, Some("op-tok"), Some("Saved."), true);
        assert_zero_js_zero_storage(&op);
        assert!(op.contains("action=\"/outliner/settings\""));
        assert!(op.contains("<a href=\"/outliner/settings\">Settings</a>"));

        let obs = render_outliner_settings_page(&updated, Some("obs-tok"), None, false);
        assert_zero_js_zero_storage(&obs);
        assert!(!obs.contains("action=\"/outliner/settings\""));
        let _ = std::fs::remove_dir_all(&dir);
    }
}
