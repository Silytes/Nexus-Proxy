use crate::config::data_dir;
use serde::{Deserialize, Serialize};
use std::fs;
use std::path::PathBuf;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::sync::watch;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize)]
struct SystemProxyBackup {
    proxy_enable: u32,
    proxy_server: Option<String>,
    proxy_override: Option<String>,
    auto_config_url: Option<String>,
}

fn backup_path() -> PathBuf {
    data_dir().join("proxy_backup.json")
}

fn build_pac_script(http_port: u16) -> String {
    format!(
        r#"function FindProxyForURL(url, host) {{
  var h = host.toLowerCase();
  if (isPlainHostName(h) || h === "localhost" || h === "127.0.0.1" || h === "::1" ||
      shExpMatch(h, "10.*") || shExpMatch(h, "192.168.*") ||
      shExpMatch(h, "172.16.*") || shExpMatch(h, "172.17.*") ||
      shExpMatch(h, "172.18.*") || shExpMatch(h, "172.19.*") ||
      shExpMatch(h, "172.2?.*") || shExpMatch(h, "172.30.*") ||
      shExpMatch(h, "172.31.*")) {{
    return "DIRECT";
  }}
  var domains = [
    "google.com",
    "googleapis.com",
    "gstatic.com",
    "googleusercontent.com",
    "g.co",
    "goo.gl",
    "youtube.com",
    "youtu.be",
    "deepmind.com",
    "deepmind.google",
    "openai.com",
    "chatgpt.com",
    "oaistatic.com",
    "oaiusercontent.com",
    "auth0.com",
    "arkoselabs.com",
    "challenges.cloudflare.com",
    "claude.ai",
    "anthropic.com",
    "claudeusercontent.com",
    "intercom.io",
    "intercomcdn.com",
    "github.com",
    "githubusercontent.com",
    "githubassets.com"
  ];
  for (var i = 0; i < domains.length; i++) {{
    var d = domains[i];
    if (h === d || dnsDomainIs(h, "." + d)) {{
      return "PROXY 127.0.0.1:{port}; DIRECT";
    }}
  }}
  return "DIRECT";
}}
"#,
        port = http_port
    )
}

#[cfg(target_os = "windows")]
fn run_ps(script: &str) -> Result<String, String> {
    let out = Command::new("powershell.exe")
        .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", script])
        .creation_flags(CREATE_NO_WINDOW)
        .output()
        .map_err(|e| format!("执行系统代理脚本失败: {}", e))?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
        return Err(if err.is_empty() {
            "系统代理设置失败".to_string()
        } else {
            err
        });
    }
    Ok(String::from_utf8_lossy(&out.stdout).trim().to_string())
}

#[cfg(target_os = "windows")]
const WININET_REFRESH_PS: &str = r#"
Add-Type -TypeDefinition @"
using System;
using System.Runtime.InteropServices;
public class WinInetHelper {
    [DllImport("wininet.dll", SetLastError = true)]
    public static extern bool InternetSetOption(IntPtr hInternet, int dwOption, IntPtr lpBuffer, int dwBufferLength);
}
"@
[WinInetHelper]::InternetSetOption([IntPtr]::Zero, 39, [IntPtr]::Zero, 0) | Out-Null
[WinInetHelper]::InternetSetOption([IntPtr]::Zero, 37, [IntPtr]::Zero, 0) | Out-Null
"#;

#[cfg(target_os = "windows")]
fn read_system_proxy_backup() -> Result<SystemProxyBackup, String> {
    let ps = r#"
$p = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
$item = Get-ItemProperty -Path $p -ErrorAction SilentlyContinue
$obj = [ordered]@{
    proxy_enable = if ($null -ne $item.ProxyEnable) { [int]$item.ProxyEnable } else { 0 }
    proxy_server = if ($item.PSObject.Properties.Name -contains 'ProxyServer') { [string]$item.ProxyServer } else { $null }
    proxy_override = if ($item.PSObject.Properties.Name -contains 'ProxyOverride') { [string]$item.ProxyOverride } else { $null }
    auto_config_url = if ($item.PSObject.Properties.Name -contains 'AutoConfigURL') { [string]$item.AutoConfigURL } else { $null }
}
$obj | ConvertTo-Json -Compress
"#;
    let json_str = run_ps(ps)?;
    serde_json::from_str::<SystemProxyBackup>(&json_str)
        .map_err(|e| format!("解析系统代理备份失败: {}", e))
}

#[cfg(target_os = "windows")]
fn apply_system_pac(pac_url: &str) -> Result<(), String> {
    let escaped = pac_url.replace('\'', "''");
    let ps = format!(
        r#"
$p = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
Set-ItemProperty -Path $p -Name ProxyEnable -Value 0 -Type DWord
Set-ItemProperty -Path $p -Name AutoConfigURL -Value '{url}' -Type String
{refresh}
"#,
        url = escaped,
        refresh = WININET_REFRESH_PS
    );
    run_ps(&ps)?;
    Ok(())
}

#[cfg(target_os = "windows")]
fn restore_system_proxy(backup: &SystemProxyBackup) -> Result<(), String> {
    let set_str = |name: &str, val: &Option<String>| -> String {
        match val {
            Some(v) => format!(
                "Set-ItemProperty -Path $p -Name {name} -Value '{}' -Type String",
                v.replace('\'', "''")
            ),
            None => format!(
                "Remove-ItemProperty -Path $p -Name {name} -ErrorAction SilentlyContinue"
            ),
        }
    };
    let ps = format!(
        r#"
$p = 'HKCU:\Software\Microsoft\Windows\CurrentVersion\Internet Settings'
Set-ItemProperty -Path $p -Name ProxyEnable -Value {en} -Type DWord
{psrv}
{povr}
{pac}
{refresh}
"#,
        en = backup.proxy_enable,
        psrv = set_str("ProxyServer", &backup.proxy_server),
        povr = set_str("ProxyOverride", &backup.proxy_override),
        pac = set_str("AutoConfigURL", &backup.auto_config_url),
        refresh = WININET_REFRESH_PS
    );
    run_ps(&ps)?;
    Ok(())
}

#[cfg(not(target_os = "windows"))]
fn read_system_proxy_backup() -> Result<SystemProxyBackup, String> {
    Err("PAC 系统代理仅支持 Windows".to_string())
}

#[cfg(not(target_os = "windows"))]
fn apply_system_pac(_pac_url: &str) -> Result<(), String> {
    Err("PAC 系统代理仅支持 Windows".to_string())
}

#[cfg(not(target_os = "windows"))]
fn restore_system_proxy(_backup: &SystemProxyBackup) -> Result<(), String> {
    Ok(())
}

/// Restores original Windows system proxy settings if a previous session left a backup behind.
pub fn restore_if_backup_exists() -> bool {
    let path = backup_path();
    let Ok(raw) = fs::read_to_string(&path) else {
        return false;
    };
    let Ok(backup) = serde_json::from_str::<SystemProxyBackup>(&raw) else {
        let _ = fs::remove_file(&path);
        return false;
    };
    let ok = restore_system_proxy(&backup).is_ok();
    if ok {
        let _ = fs::remove_file(&path);
    }
    ok
}

pub struct PacManager {
    active: Arc<AtomicBool>,
    expires_at: Arc<AtomicU64>,
    shutdown_tx: Mutex<Option<watch::Sender<bool>>>,
}

impl PacManager {
    pub fn new() -> Self {
        Self {
            active: Arc::new(AtomicBool::new(false)),
            expires_at: Arc::new(AtomicU64::new(0)),
            shutdown_tx: Mutex::new(None),
        }
    }

    pub fn is_active(&self) -> bool {
        self.active.load(Ordering::SeqCst)
    }

    pub fn expires_at(&self) -> Option<u64> {
        if !self.is_active() {
            return None;
        }
        let ts = self.expires_at.load(Ordering::SeqCst);
        if ts == 0 {
            None
        } else {
            Some(ts)
        }
    }

    pub async fn start(
        &self,
        pac_port: u16,
        http_port: u16,
        duration_minutes: u16,
    ) -> Result<u64, String> {
        if self.is_active() {
            return Ok(self.expires_at.load(Ordering::SeqCst));
        }

        // Bind local PAC server first so Windows never receives a dead AutoConfigURL.
        let addr = format!("127.0.0.1:{}", pac_port);
        let listener = TcpListener::bind(&addr)
            .await
            .map_err(|e| format!("PAC 服务端口 {} 被占用或无法监听: {}", pac_port, e))?;

        // Backup existing system proxy only if no backup file already exists.
        let bp = backup_path();
        if !bp.exists() {
            let backup = read_system_proxy_backup()?;
            let json = serde_json::to_string_pretty(&backup).map_err(|e| e.to_string())?;
            fs::write(&bp, json).map_err(|e| format!("保存系统代理备份失败: {}", e))?;
        }

        let pac_url = format!("http://127.0.0.1:{}/oauth.pac", pac_port);
        if let Err(e) = apply_system_pac(&pac_url) {
            let _ = restore_if_backup_exists();
            return Err(e);
        }

        let now_secs = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_secs())
            .unwrap_or(0);
        let exp = now_secs + (duration_minutes as u64) * 60;
        self.expires_at.store(exp, Ordering::SeqCst);
        self.active.store(true, Ordering::SeqCst);

        let (tx, mut rx) = watch::channel(false);
        *self.shutdown_tx.lock().unwrap() = Some(tx);

        let pac_body = build_pac_script(http_port);
        tokio::spawn(async move {
            let mut buf = [0u8; 1024];
            loop {
                tokio::select! {
                    _ = rx.changed() => {
                        if *rx.borrow() {
                            break;
                        }
                    }
                    accepted = listener.accept() => {
                        let Ok((mut stream, _)) = accepted else {
                            continue;
                        };
                        let _ = stream.read(&mut buf).await;
                        let resp = format!(
                            "HTTP/1.1 200 OK\r\nContent-Type: application/x-ns-proxy-autoconfig; charset=utf-8\r\nCache-Control: no-store\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{}",
                            pac_body.len(),
                            pac_body
                        );
                        let _ = stream.write_all(resp.as_bytes()).await;
                        let _ = stream.shutdown().await;
                    }
                }
            }
        });

        Ok(exp)
    }

    pub fn stop(&self) -> bool {
        if let Some(tx) = self.shutdown_tx.lock().unwrap().take() {
            let _ = tx.send(true);
        }
        let was_active = self.active.swap(false, Ordering::SeqCst);
        self.expires_at.store(0, Ordering::SeqCst);
        let restored = restore_if_backup_exists();
        was_active || restored
    }
}
