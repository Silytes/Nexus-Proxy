use crate::config::{data_dir, AppSettings};
use serde::{Deserialize, Serialize};
use std::cmp::Ordering;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::net::SocketAddr;
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub const HEALTHCHECK_URL: &str = "https://www.gstatic.com/generate_204";
pub const HEALTHCHECK_TIMEOUT_MS: u64 = 5000;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProxyNode {
    pub name: String,
    pub node_type: String,
    pub delay_ms: Option<u64>,
    pub alive: Option<bool>,
    pub tested: bool,
    pub current_target: Option<String>,
    pub region: Option<String>,
}

/// Detects a normalized region code from common airport node naming conventions.
pub fn detect_node_region(name: &str) -> Option<String> {
    if name == "AI-AUTO" {
        return None;
    }
    let upper = name.to_ascii_uppercase();
    let rules: &[(&str, &[&str], &[&str])] = &[
        ("HK", &["🇭🇰", "香港", "深港", "沪港", "京港"], &["HK", "HKT", "HKG", "HONG KONG", "HONGKONG"]),
        ("TW", &["🇹🇼", "台湾", "台北", "高雄", "台中"], &["TW", "TPE", "TAIWAN"]),
        ("JP", &["🇯🇵", "日本", "东京", "大阪", "福冈"], &["JP", "JPN", "JAPAN", "TOKYO", "OSAKA"]),
        ("SG", &["🇸🇬", "新加坡", "狮城"], &["SG", "SGP", "SINGAPORE"]),
        ("US", &["🇺🇸", "美国", "洛杉矶", "圣何塞", "西雅图", "芝加哥", "纽约", "硅谷", "达拉斯"], &["US", "USA", "AMERICA", "LA", "SJ", "NYC", "SEATTLE"]),
        ("KR", &["🇰🇷", "韩国", "首尔"], &["KR", "KOR", "KOREA", "SEOUL"]),
        ("GB", &["🇬🇧", "英国", "伦敦"], &["UK", "GB", "LONDON"]),
        ("DE", &["🇩🇪", "德国", "法兰克福"], &["DE", "GERMANY", "FRANKFURT"]),
        ("FR", &["🇫🇷", "法国", "巴黎"], &["FR", "FRANCE", "PARIS"]),
        ("NL", &["🇳🇱", "荷兰", "阿姆斯特丹"], &["NL", "NETHERLANDS", "AMSTERDAM"]),
        ("CA", &["🇨🇦", "加拿大", "多伦多", "温哥华"], &["CA", "CANADA", "TORONTO"]),
        ("AU", &["🇦🇺", "澳大利亚", "澳洲", "悉尼"], &["AU", "AUSTRALIA", "SYDNEY"]),
    ];
    for (code, exact_tokens, word_tokens) in rules {
        if exact_tokens.iter().any(|t| name.contains(t)) {
            return Some((*code).to_string());
        }
        if word_tokens.iter().any(|w| {
            let mut start = 0;
            while let Some(pos) = upper[start..].find(w) {
                let abs = start + pos;
                let before_ok = abs == 0 || !upper.as_bytes()[abs - 1].is_ascii_alphabetic();
                let end = abs + w.len();
                let after_ok = end == upper.len() || !upper.as_bytes()[end].is_ascii_alphabetic();
                if before_ok && after_ok {
                    return true;
                }
                start = abs + 1;
            }
            false
        }) {
            return Some((*code).to_string());
        }
    }
    None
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

pub fn mihomo_log_path() -> PathBuf {
    let work_dir = data_dir().join("mihomo");
    let _ = fs::create_dir_all(&work_dir);
    work_dir.join("mihomo.log")
}

pub fn read_log_tail(path: &PathBuf, max_lines: usize) -> String {
    let Ok(raw) = fs::read_to_string(path) else {
        return String::new();
    };
    let lines: Vec<&str> = raw.lines().filter(|l| !l.trim().is_empty()).collect();
    let start = lines.len().saturating_sub(max_lines);
    lines[start..].join(" | ")
}

pub fn kill_child_and_wait(child: &mut Child) {
    let _ = child.kill();
    for _ in 0..10 {
        if child.try_wait().ok().flatten().is_some() {
            return;
        }
        std::thread::sleep(Duration::from_millis(80));
    }
    let _ = child.wait();
}

/// Only kills orphan processes whose ExecutablePath matches our bundled binary exactly.
pub fn cleanup_orphan_binary(target_bin: &PathBuf) {
    #[cfg(target_os = "windows")]
    {
        let Ok(canon) = fs::canonicalize(target_bin) else {
            return;
        };
        let mut path_str = canon.to_string_lossy().to_string();
        if let Some(stripped) = path_str.strip_prefix(r"\\?\") {
            path_str = stripped.to_string();
        }
        let escaped = path_str.replace('\'', "''");
        let ps = format!(
            r#"$target = '{p}'
Get-CimInstance Win32_Process | Where-Object {{ $_.ExecutablePath -and ($_.ExecutablePath -ieq $target) }} | ForEach-Object {{ Stop-Process -Id $_.ProcessId -Force -ErrorAction SilentlyContinue }}"#,
            p = escaped
        );
        let _ = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output();
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = target_bin;
    }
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
tcp-concurrent: true
unified-delay: true
keep-alive-interval: 30
keep-alive-idle: 60

dns:
  enable: true
  ipv6: false
  enhanced-mode: normal
  default-nameserver:
    - 223.5.5.5
    - 119.29.29.29
  nameserver:
    - 223.5.5.5
    - 119.29.29.29
    - https://dns.alidns.com/dns-query
    - https://doh.pub/dns-query
  proxy-server-nameserver:
    - 223.5.5.5
    - 119.29.29.29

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
      url: {hc_url}
      interval: 60
      timeout: {hc_timeout}
      lazy: false
      expected-status: 204

proxy-groups:
  - name: AI-AUTO
    type: url-test
    use:
      - user-sub
    url: {hc_url}
    interval: 60
    timeout: {hc_timeout}
    tolerance: 50
    lazy: false
    max-failed-times: 2
    expected-status: 204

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
        hc_url = HEALTHCHECK_URL,
        hc_timeout = HEALTHCHECK_TIMEOUT_MS,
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
    let log_file_path = mihomo_log_path();
    let log_file = File::create(&log_file_path).ok();
    let stderr_file = log_file.as_ref().and_then(|f| f.try_clone().ok());

    let mut cmd = Command::new(&bin);
    cmd.arg("-d").arg(work_dir).arg("-f").arg(&cfg);
    if let Some(f) = log_file {
        cmd.stdout(Stdio::from(f));
    } else {
        cmd.stdout(Stdio::null());
    }
    if let Some(f) = stderr_file {
        cmd.stderr(Stdio::from(f));
    } else {
        cmd.stderr(Stdio::null());
    }
    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let mut child = cmd.spawn().map_err(|e| format!("启动 Mihomo 失败: {}", e))?;

    // Short sanity check to catch immediate config/port-bind crashes.
    std::thread::sleep(Duration::from_millis(400));
    if let Ok(Some(exit)) = child.try_wait() {
        let tail = read_log_tail(&log_file_path, 4);
        let detail = if tail.is_empty() {
            format!("退出码 {}", exit)
        } else {
            tail
        };
        return Err(format!("Mihomo 启动后立即退出: {}", detail));
    }

    Ok(child)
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
    alive: Option<bool>,
    history: Option<Vec<DelayHistory>>,
}

#[derive(Deserialize)]
struct ProxyDetail {
    #[serde(rename = "type")]
    node_type: String,
    now: Option<String>,
    all: Option<Vec<String>>,
    alive: Option<bool>,
    history: Option<Vec<DelayHistory>>,
}

#[derive(Deserialize)]
struct DelayHistory {
    delay: u64,
}

fn build_local_client(timeout_secs: u64) -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .no_proxy()
        .timeout(Duration::from_secs(timeout_secs))
        .build()
        .map_err(|e| e.to_string())
}

fn parse_delay_state(
    history: Option<&[DelayHistory]>,
    alive_field: Option<bool>,
) -> (Option<u64>, Option<bool>, bool) {
    if let Some(items) = history {
        if let Some(last) = items.last() {
            if last.delay > 0 {
                return (Some(last.delay), Some(true), true);
            }
            return (None, Some(false), true);
        }
    }
    if alive_field == Some(false) {
        return (None, Some(false), false);
    }
    (None, alive_field, false)
}

/// Keeps `AI-AUTO` pinned at top; sorts reachable nodes by latency ascending,
/// followed by untested nodes, and finally timed-out/failed nodes.
pub fn sort_nodes(nodes: &mut Vec<ProxyNode>) {
    nodes.sort_by(|a, b| {
        if a.name == "AI-AUTO" && b.name != "AI-AUTO" {
            return Ordering::Less;
        }
        if b.name == "AI-AUTO" && a.name != "AI-AUTO" {
            return Ordering::Greater;
        }

        let rank = |n: &ProxyNode| -> (u8, u64) {
            match (n.delay_ms, n.tested, n.alive) {
                (Some(ms), _, _) if ms > 0 && n.alive != Some(false) => (0, ms),
                (_, false, _) => (1, u64::MAX),
                _ => (2, u64::MAX),
            }
        };

        let ra = rank(a);
        let rb = rank(b);
        ra.cmp(&rb).then_with(|| a.name.cmp(&b.name))
    });
}

pub async fn wait_for_api_ready(api_port: u16, max_wait_ms: u64) -> bool {
    let Ok(client) = build_local_client(2) else {
        return false;
    };
    let url = format!("http://127.0.0.1:{}/version", api_port);
    let step = 250u64;
    let mut waited = 0u64;
    while waited <= max_wait_ms {
        if let Ok(resp) = client.get(&url).send().await {
            if resp.status().is_success() {
                return true;
            }
        }
        tokio::time::sleep(Duration::from_millis(step)).await;
        waited += step;
    }
    false
}

/// Lightweight physical internet connectivity check (no DNS lookup, zero HTTP payload).
pub async fn probe_direct_internet() -> bool {
    let targets = ["223.5.5.5:53", "119.29.29.29:53"];
    for target in targets {
        if let Ok(addr) = target.parse::<SocketAddr>() {
            if let Ok(Ok(_stream)) =
                tokio::time::timeout(Duration::from_secs(2), tokio::net::TcpStream::connect(addr))
                    .await
            {
                return true;
            }
        }
    }
    false
}

/// Verifies that outbound requests through the local Mihomo HTTP proxy succeed.
pub async fn probe_proxy_health(http_port: u16) -> bool {
    let Ok(proxy) = reqwest::Proxy::all(format!("http://127.0.0.1:{}", http_port)) else {
        return false;
    };
    let Ok(client) = reqwest::Client::builder()
        .proxy(proxy)
        .timeout(Duration::from_secs(5))
        .build()
    else {
        return false;
    };
    match client.get(HEALTHCHECK_URL).send().await {
        Ok(resp) => {
            let code = resp.status().as_u16();
            code == 204 || (200..400).contains(&code)
        }
        Err(_) => false,
    }
}

pub async fn close_all_connections(api_port: u16) -> Result<(), String> {
    let client = build_local_client(5)?;
    let url = format!("http://127.0.0.1:{}/connections", api_port);
    let resp = client
        .delete(&url)
        .send()
        .await
        .map_err(|e| format!("清理旧连接失败: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("清理旧连接返回 HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn flush_dns_cache(api_port: u16) -> Result<(), String> {
    let client = build_local_client(5)?;
    let url = format!("http://127.0.0.1:{}/cache/dns/flush", api_port);
    let resp = client
        .post(&url)
        .send()
        .await
        .map_err(|e| format!("刷新 DNS 缓存失败: {}", e))?;
    if !resp.status().is_success() {
        return Err(format!("刷新 DNS 缓存返回 HTTP {}", resp.status()));
    }
    Ok(())
}

pub async fn force_refresh_provider(api_port: u16) -> Result<(), String> {
    let client = build_local_client(15)?;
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
    let client = build_local_client(6)?;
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

    let provider_url = format!("http://127.0.0.1:{}/providers/proxies/user-sub", api_port);
    if let Ok(p_resp) = client.get(&provider_url).send().await {
        if let Ok(parsed) = p_resp.json::<ProviderResponse>().await {
            if let Some(items) = parsed.proxies {
                for item in items {
                    if seen.insert(item.name.clone()) {
                        let (delay_ms, alive, tested) =
                            parse_delay_state(item.history.as_deref(), item.alive);
                        nodes.push(ProxyNode {
                            region: detect_node_region(&item.name),
                            name: item.name,
                            node_type: item.node_type,
                            delay_ms,
                            alive,
                            tested,
                            current_target: None,
                        });
                    }
                }
            }
        }
    }

    for name in group.all.clone().unwrap_or_default() {
        if name == "AI-AUTO" {
            continue;
        }
        if seen.insert(name.clone()) {
            if let Some(detail) = resp.proxies.get(&name) {
                let (delay_ms, alive, tested) =
                    parse_delay_state(detail.history.as_deref(), detail.alive);
                nodes.push(ProxyNode {
                    region: detect_node_region(&name),
                    name,
                    node_type: detail.node_type.clone(),
                    delay_ms,
                    alive,
                    tested,
                    current_target: None,
                });
            }
        }
    }

    if let Some(auto_detail) = resp.proxies.get("AI-AUTO") {
        let (mut delay_ms, mut alive, mut tested) =
            parse_delay_state(auto_detail.history.as_deref(), auto_detail.alive);
        let current_target = auto_detail.now.clone();

        // Mirror selected child latency when URLTest group itself has no recent history.
        if delay_ms.is_none() {
            if let Some(target_name) = current_target.as_deref() {
                if let Some(target_node) = nodes.iter().find(|n| n.name == target_name) {
                    delay_ms = target_node.delay_ms;
                    alive = target_node.alive;
                    tested = target_node.tested;
                }
            }
        }

        nodes.push(ProxyNode {
            name: "AI-AUTO".to_string(),
            node_type: "URLTest".to_string(),
            delay_ms,
            alive,
            tested,
            current_target,
            region: None,
        });
    }

    sort_nodes(&mut nodes);
    Ok((active, nodes))
}

pub async fn select_proxy_node(api_port: u16, node_name: &str) -> Result<(), String> {
    let client = build_local_client(6)?;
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

/// Runs concurrent healthcheck on the subscription provider and refreshes `AI-AUTO` group delay.
pub async fn test_group_delays(api_port: u16) -> Result<(String, Vec<ProxyNode>), String> {
    let client = build_local_client(20)?;

    let hc_url = format!(
        "http://127.0.0.1:{}/providers/proxies/user-sub/healthcheck?url={}&timeout={}",
        api_port, HEALTHCHECK_URL, HEALTHCHECK_TIMEOUT_MS
    );
    let hc_res = client.get(&hc_url).send().await;

    let group_delay_url = format!(
        "http://127.0.0.1:{}/group/AI-AUTO/delay?url={}&timeout={}",
        api_port, HEALTHCHECK_URL, HEALTHCHECK_TIMEOUT_MS
    );
    let group_res = client.get(&group_delay_url).send().await;

    let mut delay_map: HashMap<String, u64> = HashMap::new();
    if let Ok(resp) = group_res {
        if resp.status().is_success() {
            if let Ok(parsed) = resp.json::<HashMap<String, u64>>().await {
                delay_map = parsed;
            }
        }
    }

    if let Err(err) = hc_res {
        if delay_map.is_empty() {
            return Err(format!("测速请求失败: {}", err));
        }
    }

    let (active, mut nodes) = fetch_nodes(api_port).await?;

    // Merge fresh group delay results to eliminate provider-history lag.
    if !delay_map.is_empty() {
        for node in &mut nodes {
            if node.name == "AI-AUTO" {
                continue;
            }
            if let Some(&ms) = delay_map.get(&node.name) {
                node.tested = true;
                if ms > 0 {
                    node.delay_ms = Some(ms);
                    node.alive = Some(true);
                } else {
                    node.delay_ms = None;
                    node.alive = Some(false);
                }
            }
        }
        if let Some(auto_target) = nodes
            .iter()
            .find(|n| n.name == "AI-AUTO")
            .and_then(|n| n.current_target.clone())
        {
            if let Some((ms, alive, tested)) = nodes
                .iter()
                .find(|n| n.name == auto_target)
                .map(|n| (n.delay_ms, n.alive, n.tested))
            {
                if let Some(auto_node) = nodes.iter_mut().find(|n| n.name == "AI-AUTO") {
                    auto_node.delay_ms = ms;
                    auto_node.alive = alive;
                    auto_node.tested = tested;
                }
            }
        }
        sort_nodes(&mut nodes);
    }

    Ok((active, nodes))
}
