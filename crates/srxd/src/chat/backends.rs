//! Loopback LLM, cloud proxy, and `BYO ACP` backend discovery (`CMD_CHAT_BACKEND_LIST`, `0x0099`).

use srx_proto::{BackendCandidateDto, ChatBackendListReq, ChatBackendListResp, EgressTier};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use tokio::net::TcpStream;

/// Cache TTL for loopback TCP probes (`5 s`).
pub const BACKEND_CACHE_TTL: Duration = Duration::from_secs(5);
/// Per-port loopback TCP connect timeout (`50 ms`).
pub const LOOPBACK_PROBE_TIMEOUT: Duration = Duration::from_millis(50);

const LOOPBACK_PROBES: &[(u16, &str, &str, &str)] = &[
    (11434, "ollama", "Ollama (local)", "llama3.2"),
    (8080, "llama-server", "llama.cpp server (local)", "local"),
    (8000, "vllm", "vLLM / MLX (local)", "local"),
    (1234, "lm-studio", "LM Studio (local)", "local"),
];

#[derive(Default)]
pub struct BackendProbeCache {
    cached: Mutex<Option<(Instant, Vec<BackendCandidateDto>)>>,
}

impl BackendProbeCache {
    fn get_fresh(&self) -> Option<Vec<BackendCandidateDto>> {
        let guard = self.cached.lock().ok()?;
        let (ts, items) = guard.as_ref()?;
        if ts.elapsed() < BACKEND_CACHE_TTL {
            Some(items.clone())
        } else {
            None
        }
    }

    fn store(&self, items: Vec<BackendCandidateDto>) {
        if let Ok(mut guard) = self.cached.lock() {
            *guard = Some((Instant::now(), items));
        }
    }
}

async fn probe_loopback_port(port: u16) -> bool {
    let addr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), port);
    matches!(
        tokio::time::timeout(LOOPBACK_PROBE_TIMEOUT, TcpStream::connect(addr)).await,
        Ok(Ok(_))
    )
}

/// Discovers local loopback servers, `BYO ACP` CLIs, and cloud providers gated by `egress`.
pub async fn list_chat_backends(
    cache: &BackendProbeCache,
    egress: EgressTier,
    req: &ChatBackendListReq,
) -> ChatBackendListResp {
    let candidates = if !req.force_refresh
        && let Some(hit) = cache.get_fresh()
    {
        apply_egress_policy(hit, egress)
    } else {
        let mut probed = Vec::with_capacity(LOOPBACK_PROBES.len() + 4);
        let (p0, p1, p2, p3) = tokio::join!(
            probe_loopback_port(LOOPBACK_PROBES[0].0),
            probe_loopback_port(LOOPBACK_PROBES[1].0),
            probe_loopback_port(LOOPBACK_PROBES[2].0),
            probe_loopback_port(LOOPBACK_PROBES[3].0),
        );
        let results = [p0, p1, p2, p3];
        for (idx, (port, provider, label, model_id)) in LOOPBACK_PROBES.iter().enumerate() {
            let up = results[idx];
            probed.push(BackendCandidateDto {
                id: format!("local:127.0.0.1:{port}"),
                label: (*label).to_owned(),
                trust_tier: "local".to_owned(),
                provider: (*provider).to_owned(),
                model_id: (*model_id).to_owned(),
                endpoint_kind: "openai_sse".to_owned(),
                available: up,
                reason: if up {
                    None
                } else {
                    Some("backend_unavailable".to_owned())
                },
            });
        }

        let claude_bin = srx_sys::resolve_helper_bin("claude");
        probed.push(BackendCandidateDto {
            id: "acp:claude".to_owned(),
            label: "Claude CLI (BYO ACP)".to_owned(),
            trust_tier: "byo_acp".to_owned(),
            provider: "claude".to_owned(),
            model_id: "default".to_owned(),
            endpoint_kind: "acp".to_owned(),
            available: claude_bin.is_some(),
            reason: if claude_bin.is_some() {
                None
            } else {
                Some("backend_unavailable".to_owned())
            },
        });

        for (provider, label, model_id) in [
            (
                "anthropic",
                "Anthropic (via srx-proxy)",
                "claude-sonnet-4-5",
            ),
            ("openai", "OpenAI (via srx-proxy)", "gpt-4.1"),
            (
                "openrouter",
                "OpenRouter (via srx-proxy)",
                "anthropic/claude-sonnet-4",
            ),
        ] {
            probed.push(BackendCandidateDto {
                id: format!("cloud:{provider}"),
                label: label.to_owned(),
                trust_tier: "cloud".to_owned(),
                provider: provider.to_owned(),
                model_id: model_id.to_owned(),
                endpoint_kind: "proxy_sse".to_owned(),
                available: true,
                reason: None,
            });
        }
        cache.store(probed.clone());
        apply_egress_policy(probed, egress)
    };

    ChatBackendListResp {
        egress_tier: format!("{egress:?}"),
        candidates,
    }
}

fn apply_egress_policy(
    mut items: Vec<BackendCandidateDto>,
    egress: EgressTier,
) -> Vec<BackendCandidateDto> {
    if egress == EgressTier::AirgapLocal {
        for item in &mut items {
            if item.trust_tier == "cloud" {
                item.available = false;
                item.reason = Some("egress_blocked".to_owned());
            }
        }
    }
    items
}
