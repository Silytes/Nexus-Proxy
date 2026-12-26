use crate::config::{data_dir, AppSettings};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::PathBuf;
use std::process::{Child, Command};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub name: String,
    pub node_type: String,
    pub delay_ms: Option<u64>,
}

pub fn locate_mihomo_binary() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("binaries").join("mihomo.exe"))),
        std::env::current_exe()
            .ok()
            .and_then(|p| p.parent().map(|d| d.join("mihomo.exe"))),
        Some(PathBuf::from("src-tauri/binaries/mihomo.exe")),
        Some(PathBuf::from("binaries/mihomo.exe")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub fn generate_mihomo_config(settings: &AppSettings) -> Result<PathBuf, String> {
    if settings.subscription_url.trim().is_empty() {
        return Err("请先填入订阅地址".to_string());
    }
    let work_dir = data_dir().join("mihomo");
    fs::create_dir_all(&work_dir).map_err(|e| e.to_string())?;

    let escaped_url = settings.subscription_url.trim().replace('"', "\\\"");
    let yaml = format!(
        r#"port: {http_port}
socks-port: {socks_port}
allow-lan: false
mode: rule
log-level: warning
external-controller: 127.0.0.1:{api_port}
ipv6: false

proxy-providers:
  user-sub:
    type: http
    url: "{sub_url}"
    path: ./sub_cache.yaml
    interval: 3600
    header:
      User-Agent:
        - "clash-verge/v2.0.0"
    health-check:
      enable: true
      url: https://www.gstatic.com/generate_204
      interval: 300

proxy-groups:
  - name: AI-AUTO
    type: url-test
    use:
      - user-sub
    url: https://www.gstatic.com/generate_204
    interval: 300
    tolerance: 50

  - name: AI-PROXY
    type: select
    proxies:
      - AI-AUTO
    use:
      - user-sub

rules:
  - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
  - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
  - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
  - IP-CIDR,172.16.0.0/12,DIRECT,no-resolve
  - MATCH,AI-PROXY
"#,
        http_port = settings.http_port,
        socks_port = settings.socks_port,
        api_port = settings.api_port,
        sub_url = escaped_url,
    );

    let cfg_path = work_dir.join("config.yaml");
    let tmp_path = work_dir.join("config.yaml.tmp");
    fs::write(&tmp_path, yaml).map_err(|e| e.to_string())?;
    fs::rename(&tmp_path, &cfg_path).map_err(|e| e.to_string())?;
    Ok(cfg_path)
}

pub fn spawn_mihomo(settings: &AppSettings) -> Result<Child, String> {
    let bin = locate_mihomo_binary().ok_or_else(|| {
        "未找到 mihomo.exe，请先运行 scripts/setup-env.ps1".to_string()
    })?;
    let cfg = generate_mihomo_config(settings)?;
    let work_dir = cfg.parent().unwrap_or_else(|| std::path::Path::new("."));

    let mut cmd = Command::new(bin);
    cmd.arg("-d").arg(work_dir).arg("-f").arg(&cfg);
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    cmd.spawn().map_err(|e| format!("启动 Mihomo 失败: {}", e))
}

#[derive(Deserialize)]
struct ProxiesResponse {
    proxies: HashMap<String, ProxyDetail>,
}

#[derive(Deserialize)]
struct ProviderResponse {
    proxies: Option<Vec<ProviderProxyItem>>,
}

#[derive(Deserialize)]
struct ProviderProxyItem {
    name: String,
    #[serde(rename = "type")]
    node_type: String,
    history: Option<Vec<DelayHistory>>,
}

#[derive(Deserialize)]
struct ProxyDetail {
    #[serde(rename = "type")]
    node_type: String,
    now: Option<String>,
    all: Option<Vec<String>>,
    history: Option<Vec<DelayHistory>>,
}

#[derive(Deserialize)]
struct DelayHistory {
    delay: u64,
}

fn build_local_client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .build()
        .map_err(|e| e.to_string())
}

pub async fn close_all_connections(api_port: u16) -> Result<(), String> {
    let client = build_local_client()?;
    let url = format!("http://127.0.0.1:{}/connections", api_port);
    let _ = client.delete(&url).send().await;
    let hc = format!(
        "http://127.0.0.1:{}/providers/proxies/user-sub/healthcheck",
        api_port
    );
    let _ = client.get(&hc).send().await;
    Ok(())
}

pub async fn force_refresh_provider(api_port: u16) -> Result<(), String> {
    let client = build_local_client()?;
    let url = format!("http://127.0.0.1:{}/providers/proxies/user-sub", api_port);
    let resp = client
        .put(&url)
        .send()
        .await
        .map_err(|e| format!("刷新订阅失败: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("订阅更新返回 HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn fetch_nodes(api_port: u16) -> Result<(String, Vec<ProxyNode>), String> {
    let client = build_local_client()?;
    let proxies_url = format!("http://127.0.0.1:{}/proxies", api_port);
    let resp: ProxiesResponse = client
        .get(&proxies_url)
        .send()
        .await
        .map_err(|e| format!("无法连接 Mihomo API: {}", e))?
        .json()
        .await
        .map_err(|e| e.to_string())?;

    let group = resp
        .proxies
        .get("AI-PROXY")
        .ok_or_else(|| "策略组尚未就绪".to_string())?;
    let active = group.now.clone().unwrap_or_else(|| "AI-AUTO".to_string());

    let mut nodes: Vec<ProxyNode> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();

    if let Some(auto_detail) = resp.proxies.get("AI-AUTO") {
        let delay_ms = auto_detail
            .history
            .as_ref()
            .and_then(|h| h.last())
            .map(|d| d.delay)
            .filter(|&d| d > 0);
        nodes.push(ProxyNode {
            name: "AI-AUTO".to_string(),
            node_type: "URLTest".to_string(),
            delay_ms,
        });
        seen.insert("AI-AUTO".to_string());
    }

    let provider_url = format!("http://127.0.0.1:{}/providers/proxies/user-sub", api_port);
    if let Ok(p_resp) = client.get(&provider_url).send().await {
        if let Ok(parsed) = p_resp.json::<ProviderResponse>().await {
            if let Some(items) = parsed.proxies {
                for item in items {
                    if seen.insert(item.name.clone()) {
                        let delay_ms = item
                            .history
                            .as_ref()
                            .and_then(|h| h.last())
                            .map(|d| d.delay)
                            .filter(|&d| d > 0);
                        nodes.push(ProxyNode {
                            name: item.name,
                            node_type: item.node_type,
                            delay_ms,
                        });
                    }
                }
            }
        }
    }

    for name in group.all.clone().unwrap_or_default() {
        if seen.insert(name.clone()) {
            if let Some(detail) = resp.proxies.get(&name) {
                let delay_ms = detail
                    .history
                    .as_ref()
                    .and_then(|h| h.last())
                    .map(|d| d.delay)
                    .filter(|&d| d > 0);
                nodes.push(ProxyNode {
                    name,
                    node_type: detail.node_type.clone(),
                    delay_ms,
                });
            }
        }
    }

    Ok((active, nodes))
}

pub async fn select_proxy_node(api_port: u16, node_name: &str) -> Result<(), String> {
    let client = build_local_client()?;
    let url = format!("http://127.0.0.1:{}/proxies/AI-PROXY", api_port);
    let body = serde_json::json!({ "name": node_name });
    let resp = client
        .put(&url)
        .json(&body)
        .send()
        .await
        .map_err(|e| e.to_string())?;
    if !resp.status().is_success() {
        return Err(format!("切换节点失败: HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn test_group_delays(api_port: u16) -> Result<Vec<ProxyNode>, String> {
    let client = build_local_client()?;
    let url = format!(
        "http://127.0.0.1:{}/providers/proxies/user-sub/healthcheck",
        api_port
    );
    let _ = client.get(&url).send().await;
    let (_, nodes) = fetch_nodes(api_port).await?;
    Ok(nodes)
}
