#![forbid(unsafe_code)]
#![deny(rust_2018_idioms)]

//! `srx-agent` CLI binary for prompt-budget inspection and `ACP` dry-run checks.

use srx_agent::{
    AccountHandle, AgentLoopConfig, AgentLoopRunner, AgentTurnEvent, BlobDigest, CacheRetention,
    CancelToken, CompactionGuard, GrammarConstraint, LlmRequest, LlmTransport,
    LoopbackProxyTransport, MINIMAL_HELLO_TAX_TOKENS, ModelIntent, OVERFLOW_RETRY_FACTORS,
    PromptAssembler, PromptBudget, READ_ONLY_TOOLS, WireProtocol, cached_secret_matcher,
    execute_hyperplan_worker, execute_loop_tick_worker, execute_work_wave_worker, sha256_blob,
};
use srx_policy::{
    AgentMode, AutonomyMode, CedarPolicyEngine, EgressTier, PolicyContext, PolicyEngine,
    PolicyRequest, PolicyVerdict, SandboxTier, ScrubStatus, SecretMatcher, StreamingTokenRedactor,
    SurfaceKind, TrustRank, classify_agent_tool,
};
use srx_proto::{
    ContentDigest, HyperplanWorkerRequest, IdempotencyKey, LoopTickWorkerRequest, PlanOp,
    SessionId, WorkWaveWorkerRequest,
};
use std::collections::BTreeMap;
use std::env;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_HYPERPLAN_STDIN_BYTES: u64 = 256 * 1024;

fn project_a2a_task_summary(resp: &serde_json::Value) -> Option<srx_proto::A2aTaskSummary> {
    let result = resp.get("result")?.clone();
    let task: srx_agent::A2aTask = serde_json::from_value(result).ok()?;
    let status = match task.state {
        srx_agent::A2aTaskState::Submitted => srx_proto::A2aTaskStatus::Submitted,
        srx_agent::A2aTaskState::Working => srx_proto::A2aTaskStatus::Working,
        srx_agent::A2aTaskState::InputRequired => srx_proto::A2aTaskStatus::InputRequired,
        srx_agent::A2aTaskState::Completed => srx_proto::A2aTaskStatus::Completed,
        srx_agent::A2aTaskState::Canceled => srx_proto::A2aTaskStatus::Canceled,
        srx_agent::A2aTaskState::Failed => srx_proto::A2aTaskStatus::Failed,
    };
    let summary = task
        .messages
        .iter()
        .rev()
        .flat_map(|m| m.parts.iter().rev())
        .find_map(|p| match p {
            srx_agent::A2aPart::Text { text } => Some(text.clone()),
            srx_agent::A2aPart::Data { .. } => None,
        })
        .unwrap_or_default();
    Some(srx_proto::A2aTaskSummary {
        id: task.id,
        context_id: task.context_id,
        status,
        trust_rank: srx_proto::TrustRank::UntrustedExternal,
        summary,
    })
}

fn validate_daemon_state_dir(raw: &str) -> Result<PathBuf, String> {
    let path = std::path::Path::new(raw);
    if raw.trim().is_empty() || raw.trim() != raw {
        return Err("--daemon-state-dir must be a non-empty trimmed path".to_owned());
    }
    if raw.chars().any(srx_proto::is_invisible_or_control) {
        return Err("--daemon-state-dir contains control or invisible characters".to_owned());
    }
    if path
        .components()
        .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("--daemon-state-dir must not contain parent traversal".to_owned());
    }
    Ok(path.to_path_buf())
}

fn push_a2a_task_to_daemon(state_dir: &std::path::Path, task: srx_proto::A2aTaskSummary) {
    #[cfg(unix)]
    {
        let sock = state_dir.join("client.sock");
        let Ok(mut client) =
            srx_proto::LocalRpcClient::connect(&sock, srx_proto::SocketPlane::Client)
        else {
            return;
        };
        let req = srx_proto::ProtocolSurfaceIngestReq {
            a2a_task: Some(task),
            ag_ui_event: None,
            lsp_diag: None,
        };
        if let Ok(body) = serde_json::to_vec(&req) {
            let _ = client.call_raw(srx_proto::CMD_PROTOCOL_SURFACE_INGEST, body);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (state_dir, task);
    }
}

#[cfg(test)]
fn run_a2a_ndjson_streams<R: std::io::BufRead, W: std::io::Write>(
    reader: &mut R,
    writer: &mut W,
) -> Result<usize, String> {
    run_a2a_ndjson_streams_with_daemon(reader, writer, None)
}

fn run_a2a_ndjson_streams_with_daemon<R: std::io::BufRead, W: std::io::Write>(
    reader: &mut R,
    writer: &mut W,
    daemon_state_dir: Option<&std::path::Path>,
) -> Result<usize, String> {
    const MAX_A2A_LINES: usize = 1_024;
    let mut dispatcher = srx_agent::A2aTaskDispatcher::new();
    let mut handled = 0usize;
    let mut line = String::new();
    while handled < MAX_A2A_LINES {
        line.clear();
        let n = reader
            .read_line(&mut line)
            .map_err(|e| format!("read a2a line: {e}"))?;
        if n == 0 {
            break;
        }
        if line.len() > srx_agent::MAX_A2A_CARD_BYTES {
            return Err("A2A request line exceeds size cap".to_owned());
        }
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let resp = dispatcher
            .handle_jsonrpc(trimmed.as_bytes())
            .map_err(|e| e.to_string())?;
        if let (Some(dir), Some(summary)) = (daemon_state_dir, project_a2a_task_summary(&resp)) {
            push_a2a_task_to_daemon(dir, summary);
        }
        let encoded = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
        writeln!(writer, "{encoded}").map_err(|e| format!("write a2a line: {e}"))?;
        writer
            .flush()
            .map_err(|e| format!("flush a2a output: {e}"))?;
        handled = handled.saturating_add(1);
    }
    Ok(handled)
}

fn push_ag_ui_event_to_daemon(state_dir: &std::path::Path, event: srx_proto::AgUiSurfaceEvent) {
    #[cfg(unix)]
    {
        let sock = state_dir.join("client.sock");
        let Ok(mut client) =
            srx_proto::LocalRpcClient::connect(&sock, srx_proto::SocketPlane::Client)
        else {
            return;
        };
        let req = srx_proto::ProtocolSurfaceIngestReq {
            a2a_task: None,
            ag_ui_event: Some(event),
            lsp_diag: None,
        };
        if let Ok(body) = serde_json::to_vec(&req) {
            let _ = client.call_raw(srx_proto::CMD_PROTOCOL_SURFACE_INGEST, body);
        }
    }
    #[cfg(not(unix))]
    {
        let _ = (state_dir, event);
    }
}

#[cfg(test)]
fn verify_ag_ui_roundtrip() -> Result<serde_json::Value, String> {
    verify_ag_ui_roundtrip_with_daemon(None)
}

fn verify_ag_ui_roundtrip_with_daemon(
    daemon_state_dir: Option<&std::path::Path>,
) -> Result<serde_json::Value, String> {
    let fake_secret = format!("{}{}", "sk-", "proj-1234567890abcdefghij1234567890");
    let events = [
        srx_agent::AgUiEvent::RunStarted {
            thread_id: "thr-check".to_owned(),
            run_id: "run-check".to_owned(),
        },
        srx_agent::AgUiEvent::TextMessageContent {
            message_id: "msg-check".to_owned(),
            delta: format!("token {fake_secret}"),
        },
        srx_agent::AgUiEvent::RunFinished {
            thread_id: "thr-check".to_owned(),
            run_id: "run-check".to_owned(),
        },
    ];
    let mut scrubbed = false;
    for ev in &events {
        let frame = srx_agent::encode_ag_ui_sse_frame(ev)?;
        if frame.contains(&fake_secret) {
            return Err("AG-UI SSE frame leaked secret token".to_owned());
        }
        let decoded = srx_agent::decode_ag_ui_sse_frame(&frame)?;
        let surface_event = match decoded {
            srx_agent::AgUiEvent::RunStarted { thread_id, run_id } => {
                Some(srx_proto::AgUiSurfaceEvent::RunStarted { thread_id, run_id })
            }
            srx_agent::AgUiEvent::TextMessageContent { message_id, delta } => {
                if delta.contains(&fake_secret) {
                    return Err("AG-UI decoded event leaked secret token".to_owned());
                }
                scrubbed = true;
                Some(srx_proto::AgUiSurfaceEvent::TextDelta { message_id, delta })
            }
            srx_agent::AgUiEvent::RunFinished { thread_id, run_id } => {
                Some(srx_proto::AgUiSurfaceEvent::RunFinished { thread_id, run_id })
            }
            _ => None,
        };
        if let (Some(dir), Some(mapped)) = (daemon_state_dir, surface_event) {
            push_ag_ui_event_to_daemon(dir, mapped);
        }
    }
    Ok(serde_json::json!({
        "status": "ok",
        "events_verified": events.len(),
        "scrubbed": scrubbed,
    }))
}

fn print_help() {
    println!("srx-agent - Pure-Rust agent runtime utility");
    println!();
    println!("USAGE:");
    println!("  srx-agent check [--json]");
    println!("  srx-agent prompt-budget [--json]");
    println!("  srx-agent compaction-budget --window <u32> [--margin <u32>] [--json]");
    println!(
        "  srx-agent mode-check <build|plan|general|explore> <tool_name> [--path <rel>] [--tainted] [--json]"
    );
    println!(
        "  srx-agent run --workspace <dir> --port <p> --model <m> --prompt <text> [--host 127.0.0.1] [--protocol openai|anthropic|srx] [--upstream-host <host>] [--receipt-stdin] [--steer-file <path>] [--cancel-file <path>] [--stream-file <path>] [--daemon-state-dir <path>] [--max-turns 8] [--json]"
    );
    println!("  srx-agent hyperplan --stdin-json [--llm-port <p> --model <m> [--host 127.0.0.1]]");
    println!("  srx-agent work-wave --stdin-json");
    println!("  srx-agent loop-tick --stdin-json");
    println!("  srx-agent soak --cycles <1..=10000> [--json]");
    println!("  srx-agent soak --serve");
    println!("  srx-agent acp probe [--json]");
    println!("  srx-agent acp serve --dry-run");
    println!("  srx-agent a2a-serve [--daemon-state-dir <path>]");
    println!("  srx-agent ag-ui-check [--daemon-state-dir <path>] [--json]");
    println!("  srx-agent --help");
    println!("  srx-agent --version");
}

fn parse_flag<'a>(args: &'a [String], flag: &str) -> Result<Option<&'a str>, String> {
    let mut i = 0;
    while i < args.len() {
        if args[i] == flag {
            let Some(val) = args.get(i + 1) else {
                return Err(format!("missing value for {flag}"));
            };
            return Ok(Some(val.as_str()));
        }
        if let Some(val) = args[i].strip_prefix(&format!("{flag}=")) {
            return Ok(Some(val));
        }
        i += 1;
    }
    Ok(None)
}

fn run_compaction_budget(args: &[String], as_json: bool) -> Result<(), String> {
    for arg in args {
        if arg.starts_with("--")
            && !matches!(arg.as_str(), "--window" | "--margin" | "--json")
            && !arg.starts_with("--window=")
            && !arg.starts_with("--margin=")
        {
            return Err(format!("unknown flag '{arg}'"));
        }
    }
    let window_raw =
        parse_flag(args, "--window")?.ok_or_else(|| "missing required --window".to_owned())?;
    let window: u32 = window_raw
        .parse()
        .map_err(|_| "invalid --window".to_owned())?;
    if window == 0 {
        return Err("--window must be greater than zero".to_owned());
    }
    let default_margin = 10_000u32.min(window.saturating_sub(1));
    let margin: u32 = match parse_flag(args, "--margin")? {
        Some(raw) => raw.parse().map_err(|_| "invalid --margin".to_owned())?,
        None => default_margin,
    };
    let guard = CompactionGuard::for_window(window, margin);
    let effective = guard.effective_window();
    let saturation = guard.saturation_threshold_tokens();
    if as_json {
        println!(
            "{}",
            serde_json::json!({
                "window": window,
                "margin": margin,
                "effective_window": effective,
                "trigger_tokens": guard.trigger_tokens,
                "saturation_threshold_tokens": saturation,
                "max_compactions_per_turn": guard.max_compactions_per_turn,
                "overflow_retry_factors": OVERFLOW_RETRY_FACTORS,
            })
        );
    } else {
        println!(
            "effective_window={} trigger_tokens={} saturation_threshold_tokens={} max_compactions_per_turn={}",
            effective, guard.trigger_tokens, saturation, guard.max_compactions_per_turn
        );
    }
    Ok(())
}

fn run_mode_check(args: &[String], as_json: bool) -> Result<ExitCode, String> {
    for arg in args {
        if arg.starts_with("--")
            && !matches!(arg.as_str(), "--path" | "--tainted" | "--json")
            && !arg.starts_with("--path=")
        {
            return Err(format!("unknown flag '{arg}'"));
        }
    }
    let positional: Vec<&str> = args
        .iter()
        .enumerate()
        .filter_map(|(idx, arg)| {
            if arg.starts_with("--") {
                return None;
            }
            if idx > 0 && args[idx - 1] == "--path" {
                return None;
            }
            Some(arg.as_str())
        })
        .collect();
    let mode_raw = positional
        .first()
        .copied()
        .ok_or_else(|| "missing mode (build|plan|general|explore)".to_owned())?;
    let tool_name = positional
        .get(1)
        .copied()
        .ok_or_else(|| "missing tool name".to_owned())?;
    let mode = match mode_raw.to_ascii_lowercase().as_str() {
        "build" => AgentMode::Build,
        "plan" => AgentMode::Plan,
        "general" => AgentMode::General,
        "explore" => AgentMode::Explore,
        other => return Err(format!("unknown mode '{other}'")),
    };
    let path = parse_flag(args, "--path")?.unwrap_or(".");
    let tainted = args.iter().any(|a| a == "--tainted");

    let (action, resource_type, action_risk) = if tool_name == "execute_code" {
        ("ReadFile", "Tool", srx_policy::ActionRisk::ReadOnly)
    } else {
        classify_agent_tool(tool_name, None, false)
    };
    let resource_id = if resource_type == "File" {
        path
    } else {
        tool_name
    };

    let key = sha256_blob(b"srx-agent-cli-mode-check-key-v1").0.0;
    let engine = CedarPolicyEngine::new(key).map_err(|e| e.to_string())?;
    let req = PolicyRequest {
        principal_type: "Agent".to_owned(),
        principal_id: "srx-agent".to_owned(),
        action: action.to_owned(),
        resource_type: resource_type.to_owned(),
        resource_id: resource_id.to_owned(),
        context: PolicyContext {
            session_id: SessionId([0xC1u8; 16]),
            autonomy_mode: AutonomyMode::PairXp,
            sandbox_tier: SandboxTier::Tier2OsSandbox,
            egress_tier: EgressTier::AirgapLocal,
            agent_mode: mode,
            tainted_by_untrusted_read: tainted,
            action_consumes_tainted_input: tainted,
            target_is_pinned_llm_provider: false,
            source_trust_rank: if tainted {
                TrustRank::UntrustedExternal
            } else {
                TrustRank::OperatorSigned
            },
            action_risk,
            human_approved: false,
            hardware_biometric_verified: false,
            voice_confirmed: false,
            has_verified_tier3_override: false,
            pinned_allowlist_match: false,
            room_shared: false,
            scrubbed_clean: true,
            surface_kind: SurfaceKind::Cli,
            peer_role: "owner".to_owned(),
            peer_verified: true,
            peer_revoked: false,
            target_url_scheme: None,
            target_url_host: None,
            target_url_path: None,
            expected_source_digest: None,
            declassification: None,
        },
    };
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(1);
    let decision = engine.evaluate(&req, now_ns).map_err(|e| e.to_string())?;
    let (permitted, rule) = match decision.verdict {
        PolicyVerdict::Permit => {
            if !matches!(mode, AgentMode::Build | AgentMode::General)
                && !READ_ONLY_TOOLS.contains(&tool_name)
            {
                (false, "inv-9-plan-explore-readonly".to_owned())
            } else {
                (true, "permit".to_owned())
            }
        }
        PolicyVerdict::Forbid { rule_id } => (false, rule_id),
        PolicyVerdict::RequireApproval { advice_reason } => (false, advice_reason),
        PolicyVerdict::RequireDeclassification { rule_id, .. } => (false, rule_id),
    };
    if as_json {
        println!(
            "{}",
            serde_json::json!({
                "mode": mode_raw,
                "tool": tool_name,
                "path": path,
                "tainted": tainted,
                "permitted": permitted,
                "verdict": if permitted { "permit".to_owned() } else { format!("forbid:{rule}") },
            })
        );
    } else if permitted {
        println!("permit");
    } else {
        println!("forbid:{rule}");
    }
    Ok(if permitted {
        ExitCode::SUCCESS
    } else {
        ExitCode::from(2)
    })
}

const MAX_STREAM_FILE_BYTES: u64 = 16 * 1024 * 1024;

fn append_stream_chunk(path: &std::path::Path, chunk: &str) -> Result<(), String> {
    if chunk.is_empty() {
        return Ok(());
    }
    let raw = path
        .to_str()
        .ok_or_else(|| "stream file path must be valid UTF-8".to_owned())?;
    if raw.is_empty()
        || raw
            .chars()
            .any(|c| c.is_control() || srx_proto::is_invisible_format(c))
        || path
            .components()
            .any(|c| matches!(c, std::path::Component::ParentDir))
    {
        return Err("refusing unsafe stream file path".to_owned());
    }
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
    {
        match std::fs::symlink_metadata(parent) {
            Ok(meta) if meta.file_type().is_symlink() || !meta.is_dir() => {
                return Err(format!(
                    "refusing symlink or non-directory stream parent {}",
                    parent.display()
                ));
            }
            Ok(_) => {}
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                #[cfg(unix)]
                {
                    use std::os::unix::fs::DirBuilderExt;
                    std::fs::DirBuilder::new()
                        .recursive(true)
                        .mode(0o700)
                        .create(parent)
                        .map_err(|ce| format!("create stream parent {}: {ce}", parent.display()))?;
                }
                #[cfg(not(unix))]
                {
                    std::fs::create_dir_all(parent)
                        .map_err(|ce| format!("create stream parent {}: {ce}", parent.display()))?;
                }
            }
            Err(e) => return Err(format!("stat stream parent {}: {e}", parent.display())),
        }
    }
    if let Ok(meta) = std::fs::symlink_metadata(path)
        && (meta.file_type().is_symlink() || !meta.file_type().is_file())
    {
        return Err(format!(
            "refusing symlink or non-regular stream file {}",
            path.display()
        ));
    }
    let mut opts = std::fs::OpenOptions::new();
    opts.create(true).append(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        opts.custom_flags(srx_sys::UNIX_O_NOFOLLOW | srx_sys::UNIX_O_NONBLOCK)
            .mode(0o600);
    }
    let mut file = opts
        .open(path)
        .map_err(|e| format!("open stream file {}: {e}", path.display()))?;
    let fmeta = file
        .metadata()
        .map_err(|e| format!("fstat stream file {}: {e}", path.display()))?;
    if !fmeta.file_type().is_file() {
        return Err(format!(
            "refusing non-regular stream file {}",
            path.display()
        ));
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if fmeta.nlink() > 1 {
            return Err(format!(
                "refusing hardlinked stream file {}",
                path.display()
            ));
        }
        let _ = srx_sys::harden_regular_file_mode_0600(path, "agent-stream");
    }
    if fmeta.len().saturating_add(chunk.len() as u64) > MAX_STREAM_FILE_BYTES {
        return Err(format!(
            "stream file exceeds {MAX_STREAM_FILE_BYTES} byte limit"
        ));
    }
    file.write_all(chunk.as_bytes())
        .map_err(|e| format!("write stream file {}: {e}", path.display()))
}

fn scrub_delta_and_emit(
    redactor: &std::sync::Mutex<StreamingTokenRedactor>,
    delta: &str,
    as_json: bool,
    stream_file: Option<&std::path::Path>,
) {
    let safe = match redactor.lock() {
        Ok(mut guard) => guard.push_str(delta),
        Err(_) => cached_secret_matcher().redact(delta).0,
    };
    if safe.is_empty() {
        return;
    }
    if !as_json {
        print!("{safe}");
        let _ = std::io::stdout().flush();
    }
    if let Some(path) = stream_file {
        let _ = append_stream_chunk(path, &safe);
    }
}

/// Value-taking flags accepted by `srx-agent run`.
const RUN_VALUE_FLAGS: &[&str] = &[
    "--workspace",
    "--host",
    "--port",
    "--model",
    "--prompt",
    "--protocol",
    "--upstream-host",
    "--steer-file",
    "--cancel-file",
    "--stream-file",
    "--daemon-state-dir",
    "--max-turns",
];

/// Rejects unknown `--` flags for `srx-agent run`, skipping each flag's value.
fn reject_unknown_run_flags(args: &[String]) -> Result<(), String> {
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if RUN_VALUE_FLAGS.contains(&arg) {
            i += 2;
            continue;
        }
        let known = matches!(arg, "--receipt-stdin" | "--json")
            || RUN_VALUE_FLAGS
                .iter()
                .any(|f| arg.strip_prefix(f).is_some_and(|rest| rest.starts_with('=')));
        if arg.starts_with("--") && !known {
            return Err(format!("unknown flag '{arg}'"));
        }
        i += 1;
    }
    Ok(())
}

async fn run_agent_cli(args: &[String], as_json: bool) -> Result<(), String> {
    reject_unknown_run_flags(args)?;
    let workspace = PathBuf::from(parse_flag(args, "--workspace")?.unwrap_or("."));
    let host = parse_flag(args, "--host")?.unwrap_or("127.0.0.1");
    let port_raw =
        parse_flag(args, "--port")?.ok_or_else(|| "missing required --port".to_owned())?;
    let port: u16 = port_raw
        .parse()
        .map_err(|_| format!("invalid --port '{port_raw}'"))?;
    let model = parse_flag(args, "--model")?
        .ok_or_else(|| "missing required --model".to_owned())?
        .to_owned();
    let prompt = parse_flag(args, "--prompt")?
        .ok_or_else(|| "missing required --prompt".to_owned())?
        .to_owned();
    let proto_raw = parse_flag(args, "--protocol")?.unwrap_or("openai");
    let protocol = WireProtocol::parse_slug(proto_raw)
        .ok_or_else(|| format!("unknown --protocol '{proto_raw}'"))?;
    let max_turns: u32 = parse_flag(args, "--max-turns")?
        .unwrap_or("8")
        .parse()
        .map_err(|_| "invalid --max-turns".to_owned())?;
    let steer_file = parse_flag(args, "--steer-file")?.map(PathBuf::from);
    let cancel_file = parse_flag(args, "--cancel-file")?.map(PathBuf::from);
    let stream_file = parse_flag(args, "--stream-file")?.map(PathBuf::from);
    let daemon_state_dir = parse_flag(args, "--daemon-state-dir")?
        .map(validate_daemon_state_dir)
        .transpose()?;
    let upstream_host = parse_flag(args, "--upstream-host")?;
    let receipt_stdin = args.iter().any(|a| a == "--receipt-stdin");

    let mut transport = LoopbackProxyTransport::new(host, port)
        .map_err(|e| e.to_string())?
        .with_protocol(protocol);
    if let Some(up_host) = upstream_host {
        transport = transport
            .with_upstream_host(up_host)
            .map_err(|e| e.to_string())?;
    }
    if receipt_stdin {
        let mut raw = String::new();
        std::io::stdin()
            .read_to_string(&mut raw)
            .map_err(|e| format!("read --receipt-stdin: {e}"))?;
        let hex = raw.trim();
        if hex.len() != 64 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
            return Err("--receipt-stdin requires 64 hex characters".to_owned());
        }
        let mut seed = [0u8; 32];
        for (i, chunk) in hex.as_bytes().chunks(2).enumerate() {
            let hi = (chunk[0] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid --receipt-stdin hex".to_owned())?;
            let lo = (chunk[1] as char)
                .to_digit(16)
                .ok_or_else(|| "invalid --receipt-stdin hex".to_owned())?;
            seed[i] = u8::try_from((hi << 4) | lo).unwrap_or(0);
        }
        transport = transport.with_receipt_seed(seed);
    }
    let mut cfg = AgentLoopConfig::for_workspace(workspace, model);
    cfg.max_turns = max_turns;
    let mut runner = AgentLoopRunner::new(transport, cfg)
        .map_err(|e| e.to_string())?
        .with_command_runner(std::sync::Arc::new(srx_agent::OsCommandRunner));
    let cancel = CancelToken::new();
    let steer = runner.steer_handle();
    let cancel_watch = cancel.clone();
    let steer_watch = steer.clone();
    let redactor = std::sync::Mutex::new(StreamingTokenRedactor::new());
    let ag_ui_run_id = format!("cli-{}", std::process::id());
    if let Some(dir) = daemon_state_dir.as_deref() {
        push_ag_ui_event_to_daemon(
            dir,
            srx_proto::AgUiSurfaceEvent::RunStarted {
                thread_id: "agent-cli".to_owned(),
                run_id: ag_ui_run_id.clone(),
            },
        );
    }
    let mut outcome = match runner
        .run_prompt(&prompt, cancel, |ev| {
            if let Some(path) = cancel_file.as_ref()
                && path.is_file()
            {
                cancel_watch.cancel();
            }
            if let Some(path) = steer_file.as_ref()
                && let Some(text) =
                    srx_sys::read_regular_file_capped(path, 256 * 1024, "steer-file")
                        .ok()
                        .and_then(|b| String::from_utf8(b).ok())
            {
                let trimmed = text.trim();
                if !trimmed.is_empty() {
                    steer_watch.push_steer(trimmed);
                    let _ = srx_sys::remove_regular_file_nofollow(path, "steer-file");
                }
            }
            if let AgentTurnEvent::AssistantDelta { text, .. } = ev {
                scrub_delta_and_emit(&redactor, text, as_json, stream_file.as_deref());
            }
        })
        .await
    {
        Ok(out) => {
            if let Some(dir) = daemon_state_dir.as_deref() {
                push_ag_ui_event_to_daemon(
                    dir,
                    srx_proto::AgUiSurfaceEvent::RunFinished {
                        thread_id: "agent-cli".to_owned(),
                        run_id: ag_ui_run_id.clone(),
                    },
                );
            }
            out
        }
        Err(e) => {
            let msg = e.to_string();
            if let Some(dir) = daemon_state_dir.as_deref() {
                let safe_msg = cached_secret_matcher().redact(&msg).0;
                push_ag_ui_event_to_daemon(
                    dir,
                    srx_proto::AgUiSurfaceEvent::RunError {
                        message: safe_msg,
                        code: None,
                    },
                );
            }
            return Err(msg);
        }
    };
    let tail = match redactor.lock() {
        Ok(mut guard) => guard.finish(),
        Err(_) => String::new(),
    };
    if !tail.is_empty() {
        if !as_json {
            print!("{tail}");
            let _ = std::io::stdout().flush();
        }
        if let Some(path) = stream_file.as_deref() {
            let _ = append_stream_chunk(path, &tail);
        }
    }
    outcome.final_text = cached_secret_matcher().redact(&outcome.final_text).0;
    if as_json {
        println!(
            "{}",
            serde_json::to_string(&outcome).map_err(|e| e.to_string())?
        );
    } else {
        println!();
    }
    Ok(())
}

async fn run_hyperplan_cli(args: &[String]) -> Result<(), String> {
    let mut stdin_json = false;
    let mut i = 0;
    while i < args.len() {
        let arg = args[i].as_str();
        if arg == "--stdin-json" {
            stdin_json = true;
            i += 1;
            continue;
        }
        if matches!(arg, "--llm-port" | "--model" | "--host") {
            if i + 1 >= args.len() {
                return Err(format!("missing value for {arg}"));
            }
            i += 2;
            continue;
        }
        if arg.starts_with("--llm-port=")
            || arg.starts_with("--model=")
            || arg.starts_with("--host=")
        {
            i += 1;
            continue;
        }
        return Err(format!("unknown flag '{arg}'"));
    }
    if !stdin_json {
        return Err("missing required --stdin-json".to_owned());
    }

    let llm_port: Option<u16> = match parse_flag(args, "--llm-port")? {
        Some(raw) => Some(
            raw.parse::<u16>()
                .map_err(|_| format!("invalid --llm-port '{raw}'"))?,
        ),
        None => None,
    };
    let llm_model = parse_flag(args, "--model")?.map(str::to_owned);
    let llm_host = parse_flag(args, "--host")?.unwrap_or("127.0.0.1");
    if llm_port.is_some() != llm_model.is_some() {
        return Err("--llm-port and --model must be supplied together".to_owned());
    }

    let mut buf = Vec::new();
    std::io::stdin()
        .take(MAX_HYPERPLAN_STDIN_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read stdin: {e}"))?;
    if buf.len() as u64 > MAX_HYPERPLAN_STDIN_BYTES {
        return Err("hyperplan stdin payload exceeds 256 KiB cap".to_owned());
    }

    let req: HyperplanWorkerRequest =
        serde_json::from_slice(&buf).map_err(|e| format!("invalid hyperplan request json: {e}"))?;
    let now_ns = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| i64::try_from(d.as_nanos()).unwrap_or(i64::MAX))
        .unwrap_or(1);

    let mut resp = execute_hyperplan_worker(&req, now_ns).map_err(|e| e.to_string())?;

    if let (Some(port), Some(model)) = (llm_port, llm_model)
        && req.egress_tier != EgressTier::AirgapLocal
    {
        let transport = LoopbackProxyTransport::new(llm_host, port).map_err(|e| e.to_string())?;
        let messages_json = serde_json::json!([
            { "role": "system", "content": "Refine the task title into one short ASD-STE100 imperative phrase. Return plain text only." },
            { "role": "user", "content": req.topic }
        ])
        .to_string();
        let digest_bytes = sha256_blob(messages_json.as_bytes()).0.0;
        let llm_req = LlmRequest {
            session: SessionId([0u8; 16]),
            idempotency_key: IdempotencyKey([
                digest_bytes[0],
                digest_bytes[1],
                digest_bytes[2],
                digest_bytes[3],
                digest_bytes[4],
                digest_bytes[5],
                digest_bytes[6],
                digest_bytes[7],
                digest_bytes[8],
                digest_bytes[9],
                digest_bytes[10],
                digest_bytes[11],
                digest_bytes[12],
                digest_bytes[13],
                digest_bytes[14],
                digest_bytes[15],
            ]),
            prefix_hash: BlobDigest(ContentDigest(digest_bytes)),
            model_id: model,
            intent: ModelIntent::Quick,
            cache_retention: CacheRetention::None,
            grammar: GrammarConstraint::None,
            max_output_tokens: 64,
            messages_json,
            tools_json: None,
            trace_ctx: None,
        };
        let account = AccountHandle("loopback".to_owned());
        if let Ok((text, _usage)) = transport.complete(&account, llm_req).await {
            let trimmed = text.lines().next().unwrap_or("").trim();
            if !trimmed.is_empty()
                && cached_secret_matcher().scan(trimmed.as_bytes()) == ScrubStatus::Clean
            {
                let mut refined = String::new();
                for ch in trimmed.chars() {
                    if refined.len() + ch.len_utf8() > srx_kernel::MAX_TITLE_BYTES {
                        break;
                    }
                    refined.push(ch);
                }
                if let Some(first) = resp.batch.entries.first_mut()
                    && let PlanOp::CreateTask { title, .. } = &mut first.op
                {
                    *title = refined;
                    let new_digest = srx_kernel::DefaultPlanEngine::compute_bundle_blake3(
                        &resp.batch.entries,
                        &resp.batch.tainted_sources,
                    )
                    .map_err(|e| e.to_string())?;
                    resp.batch.bundle_blake3 = new_digest;
                    srx_kernel::DefaultPlanEngine
                        .validate_proposal_batch(&resp.batch, &[], &BTreeMap::new())
                        .map_err(|c| {
                            format!("refined batch validation failed ({} conflicts)", c.len())
                        })?;
                }
            }
        }
    }

    let out = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

fn read_capped_stdin_json(label: &str) -> Result<Vec<u8>, String> {
    let mut buf = Vec::new();
    std::io::stdin()
        .take(MAX_HYPERPLAN_STDIN_BYTES + 1)
        .read_to_end(&mut buf)
        .map_err(|e| format!("read stdin: {e}"))?;
    if buf.len() as u64 > MAX_HYPERPLAN_STDIN_BYTES {
        return Err(format!("{label} stdin payload exceeds 256 KiB cap"));
    }
    Ok(buf)
}

fn run_work_wave_cli(args: &[String]) -> Result<(), String> {
    if args.len() != 1 || args[0] != "--stdin-json" {
        return Err("usage: srx-agent work-wave --stdin-json".to_owned());
    }
    let buf = read_capped_stdin_json("work-wave")?;
    let req: WorkWaveWorkerRequest =
        serde_json::from_slice(&buf).map_err(|e| format!("invalid work-wave request json: {e}"))?;
    let resp = execute_work_wave_worker(&req).map_err(|e| e.to_string())?;
    let out = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

fn run_loop_tick_cli(args: &[String]) -> Result<(), String> {
    if args.len() != 1 || args[0] != "--stdin-json" {
        return Err("usage: srx-agent loop-tick --stdin-json".to_owned());
    }
    let buf = read_capped_stdin_json("loop-tick")?;
    let req: LoopTickWorkerRequest =
        serde_json::from_slice(&buf).map_err(|e| format!("invalid loop-tick request json: {e}"))?;
    let resp = execute_loop_tick_worker(&req).map_err(|e| e.to_string())?;
    let out = serde_json::to_string(&resp).map_err(|e| e.to_string())?;
    println!("{out}");
    Ok(())
}

const MAX_SOAK_CYCLES: u32 = 10_000;

/// Longest request line that `soak --serve` accepts (a decimal cycle count and a newline).
const MAX_SOAK_LINE_BYTES: u64 = 32;

/// Serves soak requests for `cargo xtask bench soak`. Each `stdin` line holds a cycle count; each reply is one JSON
/// line on `stdout`. The process stays alive until `stdin` closes, so a leak across requests shows in its RSS.
fn run_soak_serve() -> Result<(), String> {
    use std::io::{BufRead, Write};
    let stdin = std::io::stdin();
    let mut input = stdin.lock();
    let mut out = std::io::stdout().lock();
    let mut line = Vec::new();
    loop {
        line.clear();
        let n = (&mut input)
            .take(MAX_SOAK_LINE_BYTES)
            .read_until(b'\n', &mut line)
            .map_err(|e| format!("read soak request: {e}"))?;
        if n == 0 {
            return Ok(());
        }
        if line.last() != Some(&b'\n') {
            return Err("soak request line is too long or incomplete".to_owned());
        }
        let text = String::from_utf8_lossy(&line);
        let cycles: u32 = text
            .trim()
            .parse()
            .map_err(|_| "invalid soak request (expected a cycle count)".to_owned())?;
        let ops = run_soak_cycles(cycles)?;
        writeln!(
            out,
            "{{\"surface\":\"srx-agent\",\"cycles\":{cycles},\"ops\":{ops},\"passed\":true}}"
        )
        .and_then(|()| out.flush())
        .map_err(|e| format!("write soak reply: {e}"))?;
    }
}

fn run_soak_cli(args: &[String], as_json: bool) -> Result<(), String> {
    for arg in args {
        if arg.starts_with("--")
            && !matches!(arg.as_str(), "--cycles" | "--json" | "--serve")
            && !arg.starts_with("--cycles=")
        {
            return Err(format!("unknown flag '{arg}'"));
        }
    }
    if args.iter().any(|a| a == "--serve") {
        if args.len() != 1 {
            return Err("--serve takes no other flags".to_owned());
        }
        return run_soak_serve();
    }
    let raw =
        parse_flag(args, "--cycles")?.ok_or_else(|| "missing required --cycles".to_owned())?;
    let cycles: u32 = raw
        .parse()
        .map_err(|_| format!("invalid --cycles value '{raw}'"))?;
    let ops = run_soak_cycles(cycles)?;
    if as_json {
        println!("{{\"surface\":\"srx-agent\",\"cycles\":{cycles},\"ops\":{ops},\"passed\":true}}");
    } else {
        println!("srx-agent soak passed=true cycles={cycles} ops={ops}");
    }
    Ok(())
}

fn run_soak_cycles(cycles: u32) -> Result<u64, String> {
    if cycles == 0 || cycles > MAX_SOAK_CYCLES {
        return Err(format!("--cycles must be in 1..={MAX_SOAK_CYCLES}"));
    }
    let key = sha256_blob(b"srx-agent-soak-policy-key-v1").0.0;
    let engine = CedarPolicyEngine::new(key).map_err(|e| e.to_string())?;
    let matcher = cached_secret_matcher();
    let mut total_ops = 0u64;
    for cycle in 0..cycles {
        let mut assembler = PromptAssembler::new();
        let prompt = assembler
            .assemble(
                PromptBudget::Minimal,
                "You are Sharbh. Use concise tools and follow ASD-STE100.",
                &[],
                "workspace rules",
            )
            .map_err(|e| format!("soak prompt cycle {cycle}: {e}"))?;
        if prompt.estimated_tokens > MINIMAL_HELLO_TAX_TOKENS {
            return Err(format!("soak cycle {cycle}: prompt exceeded budget"));
        }
        total_ops += 1;

        let guard = CompactionGuard::for_window(128_000, 10_000);
        if guard.effective_window() == 0 {
            return Err(format!("soak cycle {cycle}: invalid compaction window"));
        }
        total_ops += 1;

        let allow_req = PolicyRequest {
            principal_type: "Agent".to_owned(),
            principal_id: "srx-agent".to_owned(),
            action: "ReadFile".to_owned(),
            resource_type: "File".to_owned(),
            resource_id: "src/lib.rs".to_owned(),
            context: PolicyContext {
                session_id: SessionId([0xA1u8; 16]),
                autonomy_mode: AutonomyMode::PairXp,
                sandbox_tier: SandboxTier::Tier2OsSandbox,
                egress_tier: EgressTier::AirgapLocal,
                agent_mode: AgentMode::Plan,
                tainted_by_untrusted_read: false,
                action_consumes_tainted_input: false,
                target_is_pinned_llm_provider: false,
                source_trust_rank: TrustRank::OperatorSigned,
                action_risk: srx_policy::ActionRisk::ReadOnly,
                human_approved: false,
                hardware_biometric_verified: false,
                voice_confirmed: false,
                has_verified_tier3_override: false,
                pinned_allowlist_match: false,
                room_shared: false,
                scrubbed_clean: true,
                surface_kind: SurfaceKind::Cli,
                peer_role: "owner".to_owned(),
                peer_verified: true,
                peer_revoked: false,
                target_url_scheme: None,
                target_url_host: None,
                target_url_path: None,
                expected_source_digest: None,
                declassification: None,
            },
        };
        let now_ns = 1_700_000_000_000_000_000i64.saturating_add(i64::from(cycle));
        let allow_decision = engine
            .evaluate(&allow_req, now_ns)
            .map_err(|e| format!("soak allow cycle {cycle}: {e}"))?;
        if !matches!(allow_decision.verdict, PolicyVerdict::Permit) {
            return Err(format!("soak cycle {cycle}: expected ReadFile permit"));
        }
        total_ops += 1;

        let mut deny_req = allow_req;
        deny_req.action = "WriteFile".to_owned();
        deny_req.context.action_risk = srx_policy::ActionRisk::LocalReversible;
        let deny_decision = engine
            .evaluate(&deny_req, now_ns)
            .map_err(|e| format!("soak deny cycle {cycle}: {e}"))?;
        if matches!(deny_decision.verdict, PolicyVerdict::Permit) {
            return Err(format!("soak cycle {cycle}: expected Plan WriteFile deny"));
        }
        total_ops += 1;

        let sample = format!("cycle={cycle} key=AKIAIOSFODNN7EXAMPLE123456");
        let (scrubbed, hits) = matcher.redact(&sample);
        if hits == 0 || scrubbed.contains("AKIAIOSFODNN7") {
            return Err(format!("soak cycle {cycle}: secret redaction failed"));
        }
        let _ = sha256_blob(scrubbed.as_bytes());
        total_ops += 1;
    }
    Ok(total_ops)
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let cmd = args.first().map(String::as_str).unwrap_or("--help");
    let rest = if args.len() > 1 { &args[1..] } else { &[] };
    let as_json = rest.iter().any(|a| a == "--json");

    match cmd {
        "--help" | "-h" | "help" => {
            print_help();
            ExitCode::SUCCESS
        }
        "--version" | "-V" => {
            println!("srx-agent {}", env!("CARGO_PKG_VERSION"));
            ExitCode::SUCCESS
        }
        "check" => {
            let ptc_enabled = srx_kernel::PtcConfig::default().enabled;
            let wasm_found = srx_sys::resolve_helper_bin("srx-wasm").is_some();
            let ptc_on = ptc_enabled && wasm_found;
            if as_json {
                println!(
                    "{}",
                    serde_json::json!({
                        "status": "ok",
                        "onnx": false,
                        "ptc": ptc_on,
                        "ptc_enabled": ptc_enabled,
                        "ptc_worker_found": wasm_found,
                        "cross_agent_discovery": false,
                    })
                );
            } else {
                println!(
                    "srx-agent status=ok onnx=off ptc={} cross_agent_discovery=false",
                    if ptc_on { "on" } else { "off" }
                );
            }
            ExitCode::SUCCESS
        }
        "prompt-budget" => {
            let mut assembler = PromptAssembler::new();
            let base = "You are Sharbh. Use concise tools and follow ASD-STE100.";
            match assembler.assemble(PromptBudget::Minimal, base, &[], "workspace rules") {
                Ok(prompt) => {
                    if as_json {
                        println!(
                            "{{\"estimated_tokens\":{},\"limit\":{},\"frozen_tools\":{}}}",
                            prompt.estimated_tokens,
                            MINIMAL_HELLO_TAX_TOKENS,
                            prompt.frozen_tools.len()
                        );
                    } else {
                        println!(
                            "estimated_tokens={} limit={} frozen_tools={}",
                            prompt.estimated_tokens,
                            MINIMAL_HELLO_TAX_TOKENS,
                            prompt.frozen_tools.len()
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(e) => {
                    eprintln!("error: {e}");
                    ExitCode::FAILURE
                }
            }
        }
        "compaction-budget" => match run_compaction_budget(rest, as_json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "mode-check" => match run_mode_check(rest, as_json) {
            Ok(code) => code,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "run" => match run_agent_cli(rest, as_json).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "hyperplan" => match run_hyperplan_cli(rest).await {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "work-wave" => match run_work_wave_cli(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "loop-tick" => match run_loop_tick_cli(rest) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "soak" => match run_soak_cli(rest, as_json) {
            Ok(()) => ExitCode::SUCCESS,
            Err(err) => {
                eprintln!("error: {err}");
                ExitCode::FAILURE
            }
        },
        "acp" => {
            let sub = args.get(1).map(String::as_str);
            if sub == Some("probe") {
                let entries: Vec<serde_json::Value> = srx_agent::AcpCliKind::ALL
                    .iter()
                    .map(|kind| {
                        let resolved = kind.resolve_executable();
                        serde_json::json!({
                            "cli": kind.binary_name(),
                            "installed": resolved.is_some(),
                            "path": resolved.map(|p| p.display().to_string()),
                            "allowed_hosts": kind.allowed_hosts(),
                        })
                    })
                    .collect();
                if as_json {
                    println!(
                        "{}",
                        serde_json::json!({
                            "max_children_per_session": srx_agent::MAX_ACP_CHILDREN_PER_SESSION,
                            "idle_reap_secs": srx_agent::ACP_IDLE_REAP_SECS,
                            "clis": entries,
                        })
                    );
                } else {
                    for kind in srx_agent::AcpCliKind::ALL {
                        let status = if kind.resolve_executable().is_some() {
                            "installed"
                        } else {
                            "missing"
                        };
                        println!("{}={status}", kind.binary_name());
                    }
                }
                ExitCode::SUCCESS
            } else {
                let serve = sub == Some("serve");
                let dry_run = args.iter().any(|a| a == "--dry-run");
                if serve && dry_run {
                    println!("srx-agent acp serve dry-run: protocol=acp-v2-interop ready");
                    ExitCode::SUCCESS
                } else {
                    eprintln!(
                        "error: use 'srx-agent acp probe [--json]' or 'srx-agent acp serve --dry-run'"
                    );
                    ExitCode::FAILURE
                }
            }
        }
        "a2a-serve" => {
            let mut daemon_state_dir: Option<PathBuf> = None;
            let mut i = 0usize;
            while i < rest.len() {
                let arg = rest[i].as_str();
                if arg == "--daemon-state-dir" {
                    let Some(val) = rest.get(i + 1) else {
                        eprintln!("error: missing value for --daemon-state-dir");
                        return ExitCode::FAILURE;
                    };
                    match validate_daemon_state_dir(val) {
                        Ok(p) => daemon_state_dir = Some(p),
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                    i += 2;
                } else if let Some(val) = arg.strip_prefix("--daemon-state-dir=") {
                    match validate_daemon_state_dir(val) {
                        Ok(p) => daemon_state_dir = Some(p),
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                    i += 1;
                } else {
                    eprintln!("error: unknown a2a-serve argument '{arg}'");
                    return ExitCode::FAILURE;
                }
            }
            let stdin = std::io::stdin();
            let stdout = std::io::stdout();
            match run_a2a_ndjson_streams_with_daemon(
                &mut stdin.lock(),
                &mut stdout.lock(),
                daemon_state_dir.as_deref(),
            ) {
                Ok(_) => ExitCode::SUCCESS,
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        "ag-ui-check" => {
            let mut daemon_state_dir: Option<PathBuf> = None;
            let mut i = 0usize;
            while i < rest.len() {
                let arg = rest[i].as_str();
                if arg == "--json" {
                    i += 1;
                } else if arg == "--daemon-state-dir" {
                    let Some(val) = rest.get(i + 1) else {
                        eprintln!("error: missing value for --daemon-state-dir");
                        return ExitCode::FAILURE;
                    };
                    match validate_daemon_state_dir(val) {
                        Ok(p) => daemon_state_dir = Some(p),
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                    i += 2;
                } else if let Some(val) = arg.strip_prefix("--daemon-state-dir=") {
                    match validate_daemon_state_dir(val) {
                        Ok(p) => daemon_state_dir = Some(p),
                        Err(e) => {
                            eprintln!("error: {e}");
                            return ExitCode::FAILURE;
                        }
                    }
                    i += 1;
                } else {
                    eprintln!(
                        "error: usage: srx-agent ag-ui-check [--daemon-state-dir <path>] [--json]"
                    );
                    return ExitCode::FAILURE;
                }
            }
            match verify_ag_ui_roundtrip_with_daemon(daemon_state_dir.as_deref()) {
                Ok(summary) => {
                    if as_json {
                        println!("{summary}");
                    } else {
                        println!(
                            "srx-agent ag-ui-check OK: events={} scrubbed={}",
                            summary["events_verified"], summary["scrubbed"]
                        );
                    }
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("error: {err}");
                    ExitCode::FAILURE
                }
            }
        }
        other => {
            eprintln!("error: unknown command '{other}'");
            print_help();
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod protocol_cli_tests {
    use super::*;

    #[test]
    fn a2a_serve_streams_roundtrip_and_ag_ui_check_scrubs() -> Result<(), String> {
        let send = r#"{"jsonrpc":"2.0","id":1,"method":"message/send","params":{"contextId":"ctx-cli","message":{"role":"user","parts":[{"kind":"text","text":"ping"}]}}}"#;
        let mut out = Vec::new();
        let count =
            run_a2a_ndjson_streams(&mut std::io::Cursor::new(format!("{send}\n")), &mut out)?;
        assert_eq!(count, 1);
        let resp: serde_json::Value = serde_json::from_slice(&out).map_err(|e| e.to_string())?;
        assert_eq!(resp["result"]["state"], "submitted");
        let projected = project_a2a_task_summary(&resp)
            .ok_or_else(|| "expected A2aTaskSummary projection".to_owned())?;
        assert_eq!(projected.context_id, "ctx-cli");
        assert_eq!(projected.status, srx_proto::A2aTaskStatus::Submitted);
        assert_eq!(
            projected.trust_rank,
            srx_proto::TrustRank::UntrustedExternal
        );
        assert_eq!(projected.summary, "ping");
        assert!(validate_daemon_state_dir("../bad").is_err());
        assert!(validate_daemon_state_dir("bad\u{202e}dir").is_err());

        let ag_ui = verify_ag_ui_roundtrip()?;
        assert_eq!(ag_ui["status"], "ok");
        assert_eq!(ag_ui["scrubbed"], true);
        assert_eq!(ag_ui["events_verified"], 3);
        Ok(())
    }

    #[test]
    fn stream_file_redacts_split_secret_sets_0600_and_rejects_symlink() -> Result<(), String> {
        let dir = std::env::temp_dir().join(format!(
            "srx-agent-stream-{}-{}",
            std::process::id(),
            SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map(|d| d.as_nanos())
                .unwrap_or(0)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let log_path = dir.join("stream.txt");
        let redactor = std::sync::Mutex::new(StreamingTokenRedactor::new());
        let part_a = concat!("tok=", "sk-");
        let part_b = "ant-api03-SUPERSECRETVALUE123456 end";
        scrub_delta_and_emit(&redactor, part_a, true, Some(&log_path));
        scrub_delta_and_emit(&redactor, part_b, true, Some(&log_path));
        let tail = redactor
            .lock()
            .map_err(|_| "lock poisoned".to_owned())?
            .finish();
        append_stream_chunk(&log_path, &tail)?;
        let body = std::fs::read_to_string(&log_path).map_err(|e| e.to_string())?;
        assert!(!body.contains("SUPERSECRETVALUE"));
        assert!(body.contains("[REDACTED:SRX]"));
        assert!(body.ends_with(" end"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&log_path)
                .map_err(|e| e.to_string())?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(mode, 0o600);
            let link_path = dir.join("link.txt");
            std::os::unix::fs::symlink(&log_path, &link_path).map_err(|e| e.to_string())?;
            assert!(append_stream_chunk(&link_path, "evil").is_err());

            let hard_path = dir.join("hard.txt");
            std::fs::hard_link(&log_path, &hard_path).map_err(|e| e.to_string())?;
            assert!(append_stream_chunk(&hard_path, "evil").is_err());

            let wide_path = dir.join("wide.txt");
            std::fs::write(&wide_path, "init").map_err(|e| e.to_string())?;
            std::fs::set_permissions(&wide_path, std::fs::Permissions::from_mode(0o644))
                .map_err(|e| e.to_string())?;
            append_stream_chunk(&wide_path, " more")?;
            let wide_mode = std::fs::metadata(&wide_path)
                .map_err(|e| e.to_string())?
                .permissions()
                .mode()
                & 0o777;
            assert_eq!(wide_mode, 0o600);
        }
        assert!(append_stream_chunk(std::path::Path::new("../escape.txt"), "x").is_err());
        assert!(append_stream_chunk(&dir.join("bad\u{202E}.txt"), "x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
        Ok(())
    }
}

#[cfg(test)]
mod run_flag_tests {
    use super::*;

    fn strs(v: &[&str]) -> Vec<String> {
        v.iter().map(|s| (*s).to_owned()).collect()
    }

    #[test]
    fn run_rejects_misspelled_flags_and_keeps_flag_values() {
        let typo = strs(&[
            "--port", "1", "--model", "m", "--prompt", "p", "--max-turn", "3",
        ]);
        assert_eq!(
            reject_unknown_run_flags(&typo),
            Err("unknown flag '--max-turn'".to_owned())
        );

        let valid = strs(&[
            "--port=1",
            "--model",
            "m",
            "--prompt",
            "--explain this flag",
            "--max-turns",
            "3",
            "--receipt-stdin",
            "--json",
        ]);
        assert_eq!(reject_unknown_run_flags(&valid), Ok(()));
    }
}
