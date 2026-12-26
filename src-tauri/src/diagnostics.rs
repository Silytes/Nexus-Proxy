use serde::{Deserialize, Serialize};
use std::time::{Duration, Instant};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ExitIpInfo {
    pub ip: String,
    pub country: String,
    pub org: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DiagnosticItem {
    pub service: String,
    pub target: String,
    pub ok: bool,
    pub latency_ms: Option<u64>,
    pub detail: String,
}

fn build_proxied_client(http_port: u16) -> Result<reqwest::Client, String> {
    let proxy = reqwest::Proxy::all(format!("http://127.0.0.1:{}", http_port))
        .map_err(|e| e.to_string())?;
    reqwest::Client::builder()
        .proxy(proxy)
        .timeout(Duration::from_secs(8))
        .build()
        .map_err(|e| e.to_string())
}

#[derive(Deserialize)]
struct IpInfoRaw {
    ip: Option<String>,
    country: Option<String>,
    org: Option<String>,
}

pub async fn check_exit_ip(http_port: u16) -> Result<ExitIpInfo, String> {
    let client = build_proxied_client(http_port)?;
    let raw: IpInfoRaw = client
        .get("https://ipinfo.io/json")
        .send()
        .await
        .map_err(|e| format!("出口 IP 检测失败: {}", e))?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    Ok(ExitIpInfo {
        ip: raw.ip.unwrap_or_else(|| "--".to_string()),
        country: raw.country.unwrap_or_else(|| "--".to_string()),
        org: raw.org.unwrap_or_else(|| "--".to_string()),
    })
}

pub async fn run_service_diagnostics(http_port: u16) -> Result<Vec<DiagnosticItem>, String> {
    let client = build_proxied_client(http_port)?;
    let targets = [
        ("Antigravity / Gemini", "https://generativelanguage.googleapis.com"),
        ("OpenAI / Codex", "https://api.openai.com/v1/models"),
        ("Claude", "https://claude.ai"),
        ("GitHub", "https://api.github.com"),
    ];

    let mut results = Vec::new();
    for (service, target) in targets {
        let start = Instant::now();
        match client.get(target).send().await {
            Ok(resp) => {
                let ms = start.elapsed().as_millis() as u64;
                let code = resp.status().as_u16();
                results.push(DiagnosticItem {
                    service: service.to_string(),
                    target: target.to_string(),
                    ok: code < 500,
                    latency_ms: Some(ms),
                    detail: format!("HTTP {}", code),
                });
            }
            Err(err) => {
                results.push(DiagnosticItem {
                    service: service.to_string(),
                    target: target.to_string(),
                    ok: false,
                    latency_ms: None,
                    detail: err.to_string(),
                });
            }
        }
    }
    Ok(results)
}
