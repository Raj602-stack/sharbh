//! Bounded flat `{{query ...}}` compiler and read-only SQLite executor (`design/outliner.md` §3).
//!
//! Accepts at most `2` joins, `16` clauses, `2 KiB` input, and `1,000` rows.
//! Rejects `#+BEGIN_QUERY` Datalog blocks and Clojure `:view` lambdas in `v0.1.0`.

use crate::graph::{next_graph_rev, trust_rank_val};
use crate::store::SqliteSearchIndex;
use crate::types::IndexError;
use rusqlite::hooks::{AuthAction, AuthContext, Authorization};
use rusqlite::types::Value;
use rusqlite::{Connection, params_from_iter};
use srx_proto::{
    GraphQueryDiagnostic, GraphQueryResp, GraphQueryRow, MAX_CLIENT_INLINE_PAGE_BYTES,
};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Maximum accepted raw query expression length (`2 KiB`).
pub const MAX_QUERY_BYTES: usize = 2 * 1024;
/// Maximum predicate clauses permitted in one flat query.
pub const MAX_QUERY_CLAUSES: usize = 16;
/// Maximum rows returned by one query execution.
pub const MAX_QUERY_ROWS: usize = 1_000;
/// Maximum SQL joins permitted in a `v0.1.0` flat query.
pub const QUERY_MAX_JOINS: usize = 2;
/// SQLite VM step budget interval for progress handler enforcement.
const PROGRESS_STEP_INTERVAL: i32 = 5_000;
/// Maximum progress handler ticks before aborting a query.
const MAX_PROGRESS_TICKS: u32 = 40;

/// Single allowlisted predicate inside a flat query plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum QueryClause {
    Page(String),
    Tag(String),
    Task(String),
    TaskAny(Vec<String>),
    Namespace(String),
    Priority(u8),
    HasProperty(String),
    PropertyEq {
        key: String,
        value: String,
    },
    PageProperty {
        key: String,
        value: Option<String>,
    },
    PageTag(String),
    Between {
        field: String,
        start: String,
        end: String,
    },
}

/// Logical combinator for flat query clauses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QueryLogic {
    And,
    Or,
    Not,
}

/// Parsed bounded flat query plan.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QueryPlan {
    pub logic: QueryLogic,
    pub clauses: Vec<QueryClause>,
    pub join_count: usize,
}

fn diag(code: &str, message: impl Into<String>) -> GraphQueryDiagnostic {
    GraphQueryDiagnostic {
        code: code.to_owned(),
        message: message.into(),
    }
}

/// Parses a bounded `{{query ...}}` expression without executing any code.
pub fn parse_flat_query(raw: &str) -> Result<QueryPlan, GraphQueryDiagnostic> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(diag("QUERY_EMPTY", "query expression must not be empty"));
    }
    if trimmed.len() > MAX_QUERY_BYTES {
        return Err(diag(
            "QUERY_TOO_LARGE",
            format!("query exceeds {MAX_QUERY_BYTES} bytes"),
        ));
    }
    let upper = trimmed.to_ascii_uppercase();
    if upper.contains("#+BEGIN_QUERY") {
        return Err(diag(
            "DATALOG_DEFERRED",
            "#+BEGIN_QUERY uses stratified Datalog; call CMD_GRAPH_DATALOG_QUERY (0x0818) or srx notes datalog",
        ));
    }
    if trimmed.contains(":view") {
        return Err(diag(
            "VIEW_LAMBDA_FORBIDDEN",
            "Clojure :view lambdas are rejected in Sharbh",
        ));
    }

    let inner = trimmed
        .strip_prefix("{{query")
        .and_then(|s| s.strip_suffix("}}"))
        .unwrap_or(trimmed)
        .trim();

    let atoms = extract_sexp_clauses(inner)?;
    if atoms.is_empty() {
        return Err(diag("QUERY_EMPTY", "query contains no predicate clauses"));
    }
    if atoms.len() > MAX_QUERY_CLAUSES {
        return Err(diag(
            "QUERY_TOO_MANY_CLAUSES",
            format!("query exceeds {MAX_QUERY_CLAUSES} clauses"),
        ));
    }

    let (logic, clause_strs) = if atoms.len() == 1 {
        if let Some(rest) = atoms[0].strip_prefix("and ") {
            (QueryLogic::And, extract_sexp_clauses(rest)?)
        } else if let Some(rest) = atoms[0].strip_prefix("or ") {
            (QueryLogic::Or, extract_sexp_clauses(rest)?)
        } else if let Some(rest) = atoms[0].strip_prefix("not ") {
            (QueryLogic::Not, extract_sexp_clauses(rest)?)
        } else {
            (QueryLogic::And, atoms)
        }
    } else {
        (QueryLogic::And, atoms)
    };

    if clause_strs.is_empty() || clause_strs.len() > MAX_QUERY_CLAUSES {
        return Err(diag(
            "QUERY_CLAUSE_COUNT",
            format!("query clause count must be within 1..={MAX_QUERY_CLAUSES}"),
        ));
    }

    let mut clauses = Vec::with_capacity(clause_strs.len());
    let mut needs_links_join = false;
    let mut needs_props_join = false;

    for raw_clause in clause_strs {
        let parsed = parse_single_clause(&raw_clause)?;
        match parsed {
            QueryClause::Tag(_) | QueryClause::PageTag(_) => needs_links_join = true,
            QueryClause::HasProperty(_)
            | QueryClause::PropertyEq { .. }
            | QueryClause::PageProperty { .. } => {
                needs_props_join = true;
            }
            QueryClause::Page(_)
            | QueryClause::Task(_)
            | QueryClause::TaskAny(_)
            | QueryClause::Namespace(_)
            | QueryClause::Priority(_)
            | QueryClause::Between { .. } => {}
        }
        clauses.push(parsed);
    }

    let join_count = usize::from(needs_links_join) + usize::from(needs_props_join);
    if join_count > QUERY_MAX_JOINS {
        return Err(diag(
            "QUERY_TOO_MANY_JOINS",
            format!("flat query exceeds {QUERY_MAX_JOINS} joins"),
        ));
    }

    Ok(QueryPlan {
        logic,
        clauses,
        join_count,
    })
}

fn extract_sexp_clauses(input: &str) -> Result<Vec<String>, GraphQueryDiagnostic> {
    let mut out = Vec::new();
    let mut depth = 0usize;
    let mut start = None;
    for (idx, ch) in input.char_indices() {
        match ch {
            '(' => {
                if depth == 0 {
                    start = Some(idx + 1);
                }
                depth += 1;
            }
            ')' => {
                if depth == 0 {
                    return Err(diag("QUERY_SYNTAX", "unmatched ')' in query"));
                }
                depth -= 1;
                if depth == 0
                    && let Some(s) = start.take()
                {
                    let inner = input[s..idx].trim();
                    if !inner.is_empty() {
                        out.push(inner.to_owned());
                    }
                }
            }
            _ => {}
        }
    }
    if depth != 0 {
        return Err(diag("QUERY_SYNTAX", "unclosed '(' in query"));
    }
    Ok(out)
}

fn tokenize_clause_args(raw: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    let mut in_quote = false;
    let mut escaped = false;
    for ch in raw.chars() {
        if in_quote {
            if escaped {
                cur.push(ch);
                escaped = false;
            } else if ch == '\\' {
                escaped = true;
            } else if ch == '"' {
                in_quote = false;
            } else {
                cur.push(ch);
            }
            continue;
        }
        match ch {
            '"' => in_quote = true,
            c if c.is_whitespace() => {
                if !cur.is_empty() {
                    out.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(ch),
        }
    }
    if !cur.is_empty() {
        out.push(cur);
    }
    out
}

fn normalize_task_marker(raw: &str) -> String {
    let upper = raw.to_ascii_uppercase();
    if upper == "CANCELED" {
        "CANCELLED".to_owned()
    } else {
        upper
    }
}

fn parse_single_clause(raw: &str) -> Result<QueryClause, GraphQueryDiagnostic> {
    let parts = tokenize_clause_args(raw);
    let Some((head, args)) = parts.split_first() else {
        return Err(diag("QUERY_SYNTAX", "empty predicate clause"));
    };
    match head.as_str() {
        "page" if args.len() == 1 => Ok(QueryClause::Page(args[0].to_ascii_lowercase())),
        "tag" if args.len() == 1 => Ok(QueryClause::Tag(args[0].to_ascii_lowercase())),
        "task" | "todo" if args.len() == 1 => {
            Ok(QueryClause::Task(normalize_task_marker(&args[0])))
        }
        "task" | "todo" if (2..=8).contains(&args.len()) => Ok(QueryClause::TaskAny(
            args.iter().map(|a| normalize_task_marker(a)).collect(),
        )),
        "namespace" if args.len() == 1 => Ok(QueryClause::Namespace(
            args[0].trim_matches('/').to_ascii_lowercase(),
        )),
        "priority" if args.len() == 1 => {
            let p = match args[0].to_ascii_uppercase().as_str() {
                "A" | "1" => 1,
                "B" | "2" => 2,
                "C" | "3" => 3,
                _ => {
                    return Err(diag(
                        "QUERY_BAD_PRIORITY",
                        format!("unsupported priority '{}'", args[0]),
                    ));
                }
            };
            Ok(QueryClause::Priority(p))
        }
        "has-property" if args.len() == 1 => {
            Ok(QueryClause::HasProperty(args[0].to_ascii_lowercase()))
        }
        "property" if args.len() >= 2 => Ok(QueryClause::PropertyEq {
            key: args[0].to_ascii_lowercase(),
            value: args[1..].join(" "),
        }),
        "page-property" if args.len() == 1 => Ok(QueryClause::PageProperty {
            key: args[0].to_ascii_lowercase(),
            value: None,
        }),
        "page-property" if args.len() >= 2 => Ok(QueryClause::PageProperty {
            key: args[0].to_ascii_lowercase(),
            value: Some(args[1..].join(" ")),
        }),
        "page-tags" | "page-tag" if args.len() == 1 => Ok(QueryClause::PageTag(
            args[0].trim_start_matches('#').to_ascii_lowercase(),
        )),
        "between" if args.len() == 2 => Ok(QueryClause::Between {
            field: "due".to_owned(),
            start: args[0].to_owned(),
            end: args[1].to_owned(),
        }),
        "between" if args.len() == 3 => Ok(QueryClause::Between {
            field: args[0].to_ascii_lowercase(),
            start: args[1].to_owned(),
            end: args[2].to_owned(),
        }),
        _ => Err(diag(
            "QUERY_UNSUPPORTED_PREDICATE",
            format!("unsupported predicate '{head}' in flat query"),
        )),
    }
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

fn parse_iso_date_days(raw: &str) -> Option<i64> {
    let bytes = raw.as_bytes();
    if bytes.len() != 10 {
        return None;
    }
    let sep = bytes[4];
    if (sep != b'-' && sep != b'_') || bytes[7] != sep {
        return None;
    }
    if !bytes[..4].iter().all(u8::is_ascii_digit)
        || !bytes[5..7].iter().all(u8::is_ascii_digit)
        || !bytes[8..10].iter().all(u8::is_ascii_digit)
    {
        return None;
    }
    let y = raw[..4].parse::<i32>().ok()?;
    let m = raw[5..7].parse::<u32>().ok()?;
    let d = raw[8..10].parse::<u32>().ok()?;
    let leap = (y % 4 == 0 && y % 100 != 0) || y % 400 == 0;
    let max_day = match m {
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => 31,
    };
    if !(1..=12).contains(&m) || !(1..=max_day).contains(&d) {
        return None;
    }
    Some(unix_days_from_civil(y, m, d))
}

pub(crate) fn resolve_query_date_ns(token: &str, now_secs: i64, end_of_day: bool) -> Option<i64> {
    let norm = token.trim().to_ascii_lowercase();
    let today_days = now_secs.div_euclid(86_400);
    let target_days = match norm.as_str() {
        "today" => today_days,
        "yesterday" => today_days.saturating_sub(1),
        "tomorrow" => today_days.saturating_add(1),
        _ => {
            if let Some(days) = parse_iso_date_days(&norm) {
                days
            } else {
                let (sign, rest) = if let Some(r) = norm.strip_prefix('+') {
                    (1i64, r)
                } else {
                    (-1i64, norm.strip_prefix('-')?)
                };
                if rest.len() < 2 {
                    return None;
                }
                let (num_str, unit) = rest.split_at(rest.len() - 1);
                let n = num_str.parse::<i64>().ok()?;
                if !(0..=3650).contains(&n) {
                    return None;
                }
                let mult = match unit {
                    "d" => 1i64,
                    "w" => 7i64,
                    "m" => 30i64,
                    "y" => 365i64,
                    _ => return None,
                };
                today_days.saturating_add(sign.saturating_mul(n.saturating_mul(mult)))
            }
        }
    };
    let start_ns = target_days
        .checked_mul(86_400)?
        .checked_mul(1_000_000_000)?;
    if end_of_day {
        start_ns.checked_add(86_400 * 1_000_000_000 - 1)
    } else {
        Some(start_ns)
    }
}

fn is_allowed_table(name: &str) -> bool {
    matches!(
        name,
        "graph_pages" | "graph_blocks" | "graph_links" | "graph_props" | "doc_fts" | "doc_chunks"
    )
}

pub(crate) fn attach_readonly_guards(conn: &mut Connection) -> Result<(), IndexError> {
    attach_readonly_guards_inner(conn, false)
}

pub(crate) fn attach_readonly_guards_recursive(conn: &mut Connection) -> Result<(), IndexError> {
    attach_readonly_guards_inner(conn, true)
}

fn attach_readonly_guards_inner(
    conn: &mut Connection,
    allow_recursive: bool,
) -> Result<(), IndexError> {
    let mut ticks = 0u32;
    conn.progress_handler(
        PROGRESS_STEP_INTERVAL,
        Some(move || {
            ticks = ticks.saturating_add(1);
            ticks > MAX_PROGRESS_TICKS
        }),
    )
    .map_err(storage_err)?;
    conn.authorizer(Some(move |ctx: AuthContext<'_>| match ctx.action {
        AuthAction::Select | AuthAction::Function { .. } => Authorization::Allow,
        AuthAction::Recursive if allow_recursive => Authorization::Allow,
        AuthAction::Read { table_name, .. } if is_allowed_table(table_name) => Authorization::Allow,
        AuthAction::Pragma { pragma_name, .. }
            if pragma_name.eq_ignore_ascii_case("query_only")
                || pragma_name.eq_ignore_ascii_case("temp_store") =>
        {
            Authorization::Allow
        }
        _ => Authorization::Deny,
    }))
    .map_err(storage_err)?;
    let _ = conn.busy_timeout(Duration::from_millis(2000));
    Ok(())
}

pub(crate) fn clear_readonly_guards(conn: &mut Connection) {
    let _ = conn.progress_handler(0, None::<fn() -> bool>);
    let _ = conn.authorizer(None::<fn(AuthContext<'_>) -> Authorization>);
}

/// Executes a flat `{{query ...}}` using parameterized SQL on a read-only guarded connection.
pub fn execute_flat_query(
    idx: &SqliteSearchIndex,
    vault_id: &[u8; 32],
    query_expr: &str,
    limit: u32,
) -> Result<GraphQueryResp, IndexError> {
    execute_flat_query_paged(idx, vault_id, query_expr, None, limit)
}

/// Paginated variant of [`execute_flat_query`] supporting `cursor = "offset:<n>"`.
pub fn execute_flat_query_paged(
    idx: &SqliteSearchIndex,
    vault_id: &[u8; 32],
    query_expr: &str,
    cursor: Option<&str>,
    limit: u32,
) -> Result<GraphQueryResp, IndexError> {
    let rev = next_graph_rev(idx, vault_id)?;
    let offset = cursor
        .and_then(|c| c.strip_prefix("offset:"))
        .and_then(|s| s.parse::<usize>().ok())
        .unwrap_or(0);
    let plan = match parse_flat_query(query_expr) {
        Ok(p) => p,
        Err(diagnostic) => {
            return Ok(GraphQueryResp {
                graph_rev: rev,
                rows: Vec::new(),
                next_cursor: None,
                has_more: false,
                cas_overflow_digest: None,
                diagnostic: Some(diagnostic),
            });
        }
    };

    let row_cap = usize::try_from(limit.clamp(1, u32::try_from(MAX_QUERY_ROWS).unwrap_or(1_000)))
        .unwrap_or(100);
    let mut sql = String::from(
        "SELECT p.slug, p.rel_path, b.ord, b.body_redacted, b.task_state, b.priority, b.due_ns, b.trust_rank
         FROM graph_blocks b
         JOIN graph_pages p ON p.page_id = b.page_id
         WHERE b.vault_id = ?1",
    );
    let mut bind: Vec<Value> = vec![Value::Blob(vault_id.to_vec())];
    let mut predicates: Vec<String> = Vec::with_capacity(plan.clauses.len());

    for clause in &plan.clauses {
        match clause {
            QueryClause::Page(slug) => {
                bind.push(Value::Text(slug.clone()));
                let p_idx = bind.len();
                predicates.push(format!(
                    "(LOWER(p.slug) = ?{p_idx} OR EXISTS (SELECT 1 FROM graph_links gl WHERE gl.vault_id = b.vault_id AND gl.src_block_id = b.block_id AND gl.dst_kind IN ('page','alias') AND LOWER(gl.dst_key) = ?{p_idx}))"
                ));
            }
            QueryClause::Tag(tag) => {
                bind.push(Value::Blob(vault_id.to_vec()));
                let v_idx = bind.len();
                bind.push(Value::Text(tag.clone()));
                let t_idx = bind.len();
                predicates.push(format!(
                    "EXISTS (SELECT 1 FROM graph_links l WHERE l.vault_id = ?{v_idx} AND l.src_block_id = b.block_id AND l.dst_kind = 'tag' AND l.dst_key = ?{t_idx})"
                ));
            }
            QueryClause::Task(state) => {
                bind.push(Value::Text(state.clone()));
                predicates.push(format!("b.task_state = ?{}", bind.len()));
            }
            QueryClause::TaskAny(states) => {
                let mut ph = Vec::with_capacity(states.len());
                for st in states {
                    bind.push(Value::Text(st.clone()));
                    ph.push(format!("?{}", bind.len()));
                }
                predicates.push(format!("b.task_state IN ({})", ph.join(", ")));
            }
            QueryClause::Namespace(ns) => {
                bind.push(Value::Text(ns.clone()));
                let exact_idx = bind.len();
                bind.push(Value::Text(format!("{ns}/%")));
                let prefix_idx = bind.len();
                predicates.push(format!(
                    "(LOWER(COALESCE(p.namespace, '')) = ?{exact_idx} OR LOWER(COALESCE(p.namespace, '')) LIKE ?{prefix_idx} OR LOWER(p.slug) LIKE ?{prefix_idx})"
                ));
            }
            QueryClause::Priority(prio) => {
                bind.push(Value::Integer(i64::from(*prio)));
                predicates.push(format!("b.priority = ?{}", bind.len()));
            }
            QueryClause::HasProperty(key) => {
                bind.push(Value::Blob(vault_id.to_vec()));
                let v_idx = bind.len();
                bind.push(Value::Text(key.clone()));
                let k_idx = bind.len();
                predicates.push(format!(
                    "EXISTS (SELECT 1 FROM graph_props pr WHERE pr.vault_id = ?{v_idx} AND pr.block_id = b.block_id AND pr.prop_key = ?{k_idx})"
                ));
            }
            QueryClause::PropertyEq { key, value } => {
                bind.push(Value::Blob(vault_id.to_vec()));
                let v_idx = bind.len();
                bind.push(Value::Text(key.clone()));
                let k_idx = bind.len();
                bind.push(Value::Text(value.clone()));
                let val_idx = bind.len();
                predicates.push(format!(
                    "EXISTS (SELECT 1 FROM graph_props pr WHERE pr.vault_id = ?{v_idx} AND pr.block_id = b.block_id AND pr.prop_key = ?{k_idx} AND pr.text_val = ?{val_idx})"
                ));
            }
            QueryClause::PageProperty { key, value } => {
                bind.push(Value::Blob(vault_id.to_vec()));
                let v_idx = bind.len();
                bind.push(Value::Text(key.clone()));
                let k_idx = bind.len();
                if let Some(val) = value {
                    bind.push(Value::Text(val.to_ascii_lowercase()));
                    let val_idx = bind.len();
                    predicates.push(format!(
                        "EXISTS (SELECT 1 FROM graph_blocks pb JOIN graph_props pr ON pr.vault_id = pb.vault_id AND pr.block_id = pb.block_id WHERE pb.vault_id = ?{v_idx} AND pb.page_id = b.page_id AND pb.ord = 0 AND pr.prop_key = ?{k_idx} AND LOWER(pr.text_val) = ?{val_idx})"
                    ));
                } else {
                    predicates.push(format!(
                        "EXISTS (SELECT 1 FROM graph_blocks pb JOIN graph_props pr ON pr.vault_id = pb.vault_id AND pr.block_id = pb.block_id WHERE pb.vault_id = ?{v_idx} AND pb.page_id = b.page_id AND pb.ord = 0 AND pr.prop_key = ?{k_idx})"
                    ));
                }
            }
            QueryClause::PageTag(tag) => {
                bind.push(Value::Blob(vault_id.to_vec()));
                let v_idx = bind.len();
                bind.push(Value::Text(tag.clone()));
                let t_idx = bind.len();
                predicates.push(format!(
                    "EXISTS (SELECT 1 FROM graph_blocks pb JOIN graph_links gl ON gl.vault_id = pb.vault_id AND gl.src_block_id = pb.block_id WHERE pb.vault_id = ?{v_idx} AND pb.page_id = b.page_id AND pb.ord = 0 AND gl.dst_kind = 'tag' AND gl.dst_key = ?{t_idx})"
                ));
            }
            QueryClause::Between { field, start, end } => {
                if field == "priority" {
                    let (Ok(lo), Ok(hi)) = (start.parse::<i64>(), end.parse::<i64>()) else {
                        return Ok(GraphQueryResp {
                            graph_rev: rev,
                            rows: Vec::new(),
                            next_cursor: None,
                            has_more: false,
                            cas_overflow_digest: None,
                            diagnostic: Some(diag(
                                "QUERY_BAD_RANGE",
                                "between priority expects integer bounds",
                            )),
                        });
                    };
                    bind.push(Value::Integer(lo));
                    let lo_idx = bind.len();
                    bind.push(Value::Integer(hi));
                    let hi_idx = bind.len();
                    predicates.push(format!("b.priority BETWEEN ?{lo_idx} AND ?{hi_idx}"));
                } else if matches!(field.as_str(), "due" | "scheduled" | "deadline") {
                    let now_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| i64::try_from(d.as_secs()).unwrap_or(i64::MAX))
                        .unwrap_or(0);
                    let (Some(lo_ns), Some(hi_ns)) = (
                        resolve_query_date_ns(start, now_secs, false),
                        resolve_query_date_ns(end, now_secs, true),
                    ) else {
                        return Ok(GraphQueryResp {
                            graph_rev: rev,
                            rows: Vec::new(),
                            next_cursor: None,
                            has_more: false,
                            cas_overflow_digest: None,
                            diagnostic: Some(diag(
                                "QUERY_BAD_RANGE",
                                "between date expects YYYY-MM-DD, today/yesterday/tomorrow, or (+|-)N(d|w|m|y)",
                            )),
                        });
                    };
                    bind.push(Value::Integer(lo_ns));
                    let lo_idx = bind.len();
                    bind.push(Value::Integer(hi_ns));
                    let hi_idx = bind.len();
                    predicates.push(format!(
                        "(b.due_ns IS NOT NULL AND b.due_ns BETWEEN ?{lo_idx} AND ?{hi_idx})"
                    ));
                } else {
                    bind.push(Value::Blob(vault_id.to_vec()));
                    let v_idx = bind.len();
                    bind.push(Value::Text(field.clone()));
                    let k_idx = bind.len();
                    bind.push(Value::Text(start.clone()));
                    let lo_idx = bind.len();
                    bind.push(Value::Text(end.clone()));
                    let hi_idx = bind.len();
                    predicates.push(format!(
                        "EXISTS (SELECT 1 FROM graph_props pr WHERE pr.vault_id = ?{v_idx} AND pr.block_id = b.block_id AND pr.prop_key = ?{k_idx} AND pr.text_val BETWEEN ?{lo_idx} AND ?{hi_idx})"
                    ));
                }
            }
        }
    }

    let joiner = match plan.logic {
        QueryLogic::And => " AND ",
        QueryLogic::Or => " OR ",
        QueryLogic::Not => " AND NOT ",
    };
    if matches!(plan.logic, QueryLogic::Not) {
        sql.push_str(" AND NOT (");
        sql.push_str(&predicates.join(" OR "));
        sql.push(')');
    } else if !predicates.is_empty() {
        sql.push_str(" AND (");
        sql.push_str(&predicates.join(joiner));
        sql.push(')');
    }
    sql.push_str(&format!(
        " ORDER BY p.slug ASC, b.ord ASC LIMIT 1001 OFFSET {offset}"
    ));

    let ro_conn = idx.open_readonly_query_conn()?;
    let run_on = |conn: &mut Connection| -> Result<GraphQueryResp, IndexError> {
        attach_readonly_guards(conn)?;
        let res = (|| -> Result<GraphQueryResp, IndexError> {
            let mut stmt = conn.prepare(&sql).map_err(storage_err)?;
            let mapped = stmt
                .query_map(params_from_iter(bind.iter()), |r| {
                    Ok(GraphQueryRow {
                        slug: r.get(0)?,
                        rel_path: r.get(1)?,
                        ord: u32::try_from(r.get::<_, i64>(2)?).unwrap_or(0),
                        body_redacted: r.get(3)?,
                        task_state: r.get(4)?,
                        priority: r
                            .get::<_, Option<i64>>(5)?
                            .and_then(|v| u8::try_from(v).ok()),
                        due_ns: r.get(6)?,
                        trust_rank: trust_rank_val(r.get(7)?),
                    })
                })
                .map_err(storage_err)?;

            let mut rows = Vec::new();
            let mut bytes = 0usize;
            let mut has_more = false;
            for item in mapped {
                let row = item.map_err(storage_err)?;
                let est = row.slug.len() + row.rel_path.len() + row.body_redacted.len() + 64;
                if rows.len() >= row_cap || bytes.saturating_add(est) > MAX_CLIENT_INLINE_PAGE_BYTES
                {
                    has_more = true;
                    break;
                }
                bytes = bytes.saturating_add(est);
                rows.push(row);
            }
            let next_cursor =
                has_more.then(|| format!("offset:{}", offset.saturating_add(rows.len())));
            Ok(GraphQueryResp {
                graph_rev: rev,
                rows,
                next_cursor,
                has_more,
                cas_overflow_digest: None,
                diagnostic: None,
            })
        })();
        clear_readonly_guards(conn);
        res
    };

    if let Some(mut conn) = ro_conn {
        run_on(&mut conn)
    } else {
        let mut conn = idx.lock_conn()?;
        let _ = conn.execute_batch("PRAGMA query_only = ON;");
        let out = run_on(&mut conn);
        let _ = conn.execute_batch("PRAGMA query_only = OFF;");
        out
    }
}

fn storage_err(e: rusqlite::Error) -> IndexError {
    IndexError::Storage {
        detail: e.to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::OfflineEmbedder;
    use crate::graph::index_vault_text;
    use srx_proto::TrustRank;
    use std::sync::Arc;

    #[test]
    fn rejects_begin_query_and_clojure_view_lambdas() {
        let d1 = parse_flat_query("#+BEGIN_QUERY {:query [:find ?b]}").err();
        assert_eq!(
            d1.as_ref().map(|d| d.code.as_str()),
            Some("DATALOG_DEFERRED")
        );
        let d2 = parse_flat_query("{{query (and (task TODO) (:view (fn [])))}}").err();
        assert_eq!(
            d2.as_ref().map(|d| d.code.as_str()),
            Some("VIEW_LAMBDA_FORBIDDEN")
        );
    }

    #[test]
    fn flat_query_filters_tasks_tags_properties_and_blocks_sql_injection() {
        let idx = SqliteSearchIndex::open_in_memory(Arc::new(OfflineEmbedder::unavailable()))
            .unwrap_or_else(|e| panic!("in-memory index: {e}"));
        let vault = [5u8; 32];
        let _ = index_vault_text(
            &idx,
            &vault,
            "journals/2026_12_26.md",
            true,
            "- TODO [#A] Ship parser #core\n  owner:: sarvex\n- DONE Old task #core\n",
            10,
            [1u8; 32],
            TrustRank::OperatorSigned,
        );
        let res = execute_flat_query(&idx, &vault, "{{query (and (task TODO) (tag core))}}", 50)
            .unwrap_or_else(|e| panic!("query: {e}"));
        assert!(res.diagnostic.is_none());
        assert_eq!(res.rows.len(), 1);
        assert!(res.rows[0].body_redacted.contains("Ship parser"));

        let prop_res = execute_flat_query(&idx, &vault, "{{query (property owner sarvex)}}", 50)
            .unwrap_or_else(|e| panic!("prop query: {e}"));
        assert_eq!(prop_res.rows.len(), 1);

        let inj = execute_flat_query(
            &idx,
            &vault,
            "{{query (property owner \"' OR 1=1 --\")}}",
            50,
        )
        .unwrap_or_else(|e| panic!("injection query: {e}"));
        assert_eq!(inj.rows.len(), 0);
    }

    #[test]
    fn between_date_and_relative_offsets_query_scheduled_and_deadline_blocks() {
        let now_secs = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| i64::try_from(d.as_secs()).unwrap_or(0))
            .unwrap_or(0);
        let lo = resolve_query_date_ns("-7d", now_secs, false).unwrap_or(0);
        let hi = resolve_query_date_ns("+7d", now_secs, true).unwrap_or(0);
        assert!(hi > lo);
        assert!(resolve_query_date_ns("bad-date", now_secs, false).is_none());
        // Impossible calendar dates are rejected instead of rolling into the next month.
        assert!(resolve_query_date_ns("2024-02-31", now_secs, false).is_none());
        assert!(resolve_query_date_ns("2023-02-29", now_secs, false).is_none());
        assert!(resolve_query_date_ns("2024-04-31", now_secs, false).is_none());
        assert!(resolve_query_date_ns("2024-02-29", now_secs, false).is_some());

        let idx = SqliteSearchIndex::open_in_memory(Arc::new(OfflineEmbedder::unavailable()))
            .unwrap_or_else(|e| panic!("in-memory index: {e}"));
        let vault = [7u8; 32];
        let _ = index_vault_text(
            &idx,
            &vault,
            "pages/sched.md",
            true,
            "- TODO Release prep SCHEDULED: <2026-12-28 Mon 09:00>\n- TODO Distant DEADLINE: <2030-01-10 Thu>\n",
            10,
            [2u8; 32],
            TrustRank::OperatorSigned,
        );

        let r2 = execute_flat_query(
            &idx,
            &vault,
            "{{query (between 2026-12-20 2026-12-31)}}",
            50,
        )
        .unwrap_or_else(|e| panic!("between 2-arg: {e}"));
        assert!(r2.diagnostic.is_none());
        assert_eq!(r2.rows.len(), 1);
        assert!(r2.rows[0].body_redacted.contains("Release prep"));

        let r3 = execute_flat_query(
            &idx,
            &vault,
            "{{query (between scheduled 2026-12-20 2026-12-31)}}",
            50,
        )
        .unwrap_or_else(|e| panic!("between 3-arg: {e}"));
        assert!(r3.diagnostic.is_none());
        assert_eq!(r3.rows.len(), 1);

        let bad = execute_flat_query(&idx, &vault, "{{query (between due nope +1d)}}", 50)
            .unwrap_or_else(|e| panic!("between bad: {e}"));
        assert_eq!(
            bad.diagnostic.as_ref().map(|d| d.code.as_str()),
            Some("QUERY_BAD_RANGE")
        );
    }

    #[test]
    fn multi_state_task_and_namespace_queries_filter_correctly() {
        let idx = SqliteSearchIndex::open_in_memory(Arc::new(OfflineEmbedder::unavailable()))
            .unwrap_or_else(|e| panic!("in-memory index: {e}"));
        let vault = [8u8; 32];
        let _ = index_vault_text(
            &idx,
            &vault,
            "pages/eng___rfc.md",
            true,
            "- TODO Write RFC\n- DOING Review RFC\n- DONE Old RFC\n",
            10,
            [3u8; 32],
            TrustRank::OperatorSigned,
        );
        let _ = index_vault_text(
            &idx,
            &vault,
            "pages/ops___runbook.md",
            true,
            "- TODO Rotate key\n- CANCELED Dropped item\n",
            10,
            [4u8; 32],
            TrustRank::OperatorSigned,
        );

        let canceled = execute_flat_query(&idx, &vault, "{{query (task CANCELED)}}", 50)
            .unwrap_or_else(|e| panic!("canceled query: {e}"));
        assert!(canceled.diagnostic.is_none());
        assert_eq!(canceled.rows.len(), 1);
        assert!(canceled.rows[0].body_redacted.contains("Dropped item"));

        let multi = execute_flat_query(&idx, &vault, "{{query (task TODO DOING)}}", 50)
            .unwrap_or_else(|e| panic!("multi task: {e}"));
        assert!(multi.diagnostic.is_none());
        assert_eq!(multi.rows.len(), 3);

        let ns = execute_flat_query(
            &idx,
            &vault,
            "{{query (and (namespace eng) (task TODO DOING))}}",
            50,
        )
        .unwrap_or_else(|e| panic!("ns query: {e}"));
        assert!(ns.diagnostic.is_none());
        assert_eq!(ns.rows.len(), 2);
        assert!(ns.rows.iter().all(|r| r.slug.starts_with("eng/")));
    }

    #[test]
    fn page_property_and_page_tags_queries_match_all_blocks_on_matching_pages() {
        let idx = SqliteSearchIndex::open_in_memory(Arc::new(OfflineEmbedder::unavailable()))
            .unwrap_or_else(|e| panic!("in-memory index: {e}"));
        let vault = [9u8; 32];
        let _ = index_vault_text(
            &idx,
            &vault,
            "pages/alpha.md",
            true,
            "type:: Project\nstatus:: Active\ntags:: architecture, rust\n- First block\n- TODO Ship alpha\n",
            10,
            [1u8; 32],
            TrustRank::OperatorSigned,
        );
        let _ = index_vault_text(
            &idx,
            &vault,
            "pages/beta.md",
            true,
            "type:: Note\n- TODO Read beta\n",
            10,
            [2u8; 32],
            TrustRank::OperatorSigned,
        );

        let by_val = execute_flat_query(&idx, &vault, "{{query (page-property type project)}}", 50)
            .unwrap_or_else(|e| panic!("page-property val: {e}"));
        assert!(by_val.diagnostic.is_none());
        assert_eq!(by_val.rows.len(), 2);
        assert!(by_val.rows.iter().all(|r| r.slug == "alpha"));

        let by_key = execute_flat_query(&idx, &vault, "{{query (page-property status)}}", 50)
            .unwrap_or_else(|e| panic!("page-property key: {e}"));
        assert!(by_key.diagnostic.is_none());
        assert_eq!(by_key.rows.len(), 2);

        let by_tag = execute_flat_query(&idx, &vault, "{{query (page-tags architecture)}}", 50)
            .unwrap_or_else(|e| panic!("page-tags: {e}"));
        assert!(by_tag.diagnostic.is_none());
        assert_eq!(by_tag.rows.len(), 2);

        let combo = execute_flat_query(
            &idx,
            &vault,
            "{{query (and (page-property type project) (task TODO))}}",
            50,
        )
        .unwrap_or_else(|e| panic!("combo: {e}"));
        assert!(combo.diagnostic.is_none());
        assert_eq!(combo.rows.len(), 1);
        assert!(combo.rows[0].body_redacted.contains("Ship alpha"));
    }
}
