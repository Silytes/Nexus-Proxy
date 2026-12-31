use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::process::Command;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum InterceptMode {
    ProcessTree,
    EnvLauncher,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub enum CloseAction {
    MinimizeToTray,
    Quit,
}

impl Default for CloseAction {
    fn default() -> Self {
        CloseAction::MinimizeToTray
    }
}

fn default_true() -> bool {
    true
}

fn default_pac_port() -> u16 {
    17893
}

fn default_auth_mode_minutes() -> u16 {
    3
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ManagedApp {
    pub id: String,
    pub name: String,
    pub process_names: Vec<String>,
    pub exe_path: String,
    pub is_msix: bool,
    pub enabled: bool,
    pub include_children: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AppSettings {
    pub subscription_url: String,
    pub http_port: u16,
    pub socks_port: u16,
    pub api_port: u16,
    #[serde(default = "default_pac_port")]
    pub pac_port: u16,
    pub intercept_mode: InterceptMode,
    pub selected_node: String,
    pub auto_sleep: bool,
    #[serde(default = "default_true")]
    pub auto_start_proxy: bool,
    #[serde(default)]
    pub start_minimized: bool,
    #[serde(default)]
    pub close_action: CloseAction,
    #[serde(default)]
    pub block_udp_443: bool,
    #[serde(default = "default_true")]
    pub region_fallback_enabled: bool,
    #[serde(default = "default_auth_mode_minutes")]
    pub auth_mode_minutes: u16,
    pub apps: Vec<ManagedApp>,
}

pub fn validate_settings(settings: &AppSettings) -> Result<(), String> {
    let ports = [
        ("HTTP", settings.http_port),
        ("SOCKS5", settings.socks_port),
        ("API", settings.api_port),
        ("PAC", settings.pac_port),
    ];
    let mut seen = HashSet::new();
    for (label, port) in ports {
        if port < 1024 {
            return Err(format!("{} 端口必须在 1024–65535 之间", label));
        }
        if !seen.insert(port) {
            return Err(format!("端口 {} 存在冲突，四个端口必须互不相同", port));
        }
    }
    if settings.auth_mode_minutes == 0 || settings.auth_mode_minutes > 30 {
        return Err("登录授权时长必须在 1–30 分钟之间".to_string());
    }
    Ok(())
}

/// Multi-source Windows executable locator:
/// 1. Known common directories
/// 2. Running processes
/// 3. Start Menu & Desktop .lnk shortcuts
/// 4. Windows Registry Uninstall keys
pub fn detect_windows_exe(keyword: &str, exe_names: &[&str], extra_candidates: &[String]) -> String {
    for candidate in extra_candidates {
        if !candidate.is_empty() && PathBuf::from(candidate).exists() {
            return candidate.clone();
        }
    }

    #[cfg(target_os = "windows")]
    {
        let exe_pattern = exe_names.join("|");
        let ps = format!(
            r#"
$ErrorActionPreference = 'SilentlyContinue'
# 1. Running processes
$proc = Get-Process | Where-Object {{ $_.ProcessName -match '{kw}' -and $_.Path }} | Select-Object -First 1
if ($proc -and (Test-Path $proc.Path)) {{ Write-Output $proc.Path; exit 0 }}

# 2. Start Menu & Desktop shortcuts
$sh = New-Object -ComObject WScript.Shell
$lnkDirs = @(
    "$env:APPDATA\Microsoft\Windows\Start Menu\Programs",
    "$env:ProgramData\Microsoft\Windows\Start Menu\Programs",
    "$env:USERPROFILE\Desktop",
    "$env:PUBLIC\Desktop"
)
foreach ($dir in $lnkDirs) {{
    if (Test-Path $dir) {{
        $lnks = Get-ChildItem -Path $dir -Filter '*.lnk' -Recurse | Where-Object {{ $_.Name -match '{kw}' }}
        foreach ($lnk in $lnks) {{
            $target = $sh.CreateShortcut($lnk.FullName).TargetPath
            if ($target -and (Test-Path $target) -and ($target -match '({exe_pat})$')) {{
                Write-Output $target; exit 0
            }}
        }}
    }}
}}

# 3. Registry Uninstall keys
$regPaths = @(
    'HKCU:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
    'HKLM:\Software\Microsoft\Windows\CurrentVersion\Uninstall\*',
    'HKLM:\Software\WOW6432Node\Microsoft\Windows\CurrentVersion\Uninstall\*'
)
$items = Get-ItemProperty $regPaths | Where-Object {{ $_.DisplayName -match '{kw}' }}
foreach ($it in $items) {{
    if ($it.DisplayIcon) {{
        $iconPath = ($it.DisplayIcon -split ',')[0].Trim('"')
        if ((Test-Path $iconPath) -and ($iconPath -match '\.exe$')) {{
            Write-Output $iconPath; exit 0
        }}
    }}
    if ($it.InstallLocation -and (Test-Path $it.InstallLocation)) {{
        $found = Get-ChildItem -Path $it.InstallLocation -Filter '*.exe' -Depth 2 | Where-Object {{ $_.Name -match '({exe_pat})$' }} | Select-Object -First 1
        if ($found) {{ Write-Output $found.FullName; exit 0 }}
    }}
}}
"#,
            kw = keyword,
            exe_pat = exe_pattern
        );

        if let Ok(output) = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
        {
            let found = String::from_utf8_lossy(&output.stdout)
                .lines()
                .next()
                .unwrap_or("")
                .trim()
                .to_string();
            if !found.is_empty() && PathBuf::from(&found).exists() {
                return found;
            }
        }
    }

    String::new()
}

pub fn detect_antigravity_desktop() -> String {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    let candidates = vec![
        format!(r"{}\Programs\Antigravity\Antigravity.exe", local),
        format!(r"{}\Antigravity\Antigravity.exe", local),
        format!(r"{}\Google\Antigravity\Antigravity.exe", local),
        format!(r"{}\Antigravity\Antigravity.exe", pf),
        format!(r"{}\Google\Antigravity\Antigravity.exe", pf),
    ];
    detect_windows_exe("Antigravity", &["Antigravity\\.exe"], &candidates)
}

pub fn detect_claude_desktop() -> String {
    let local = std::env::var("LOCALAPPDATA").unwrap_or_default();
    let pf = std::env::var("ProgramFiles").unwrap_or_else(|_| r"C:\Program Files".to_string());
    let candidates = vec![
        format!(r"{}\AnthropicClaude\claude.exe", local),
        format!(r"{}\Programs\Claude\Claude.exe", local),
        format!(r"{}\Claude\Claude.exe", pf),
    ];
    detect_windows_exe("Claude", &["claude\\.exe", "Claude\\.exe"], &candidates)
}

pub fn pick_exe_dialog(title: &str) -> Result<Option<String>, String> {
    #[cfg(target_os = "windows")]
    {
        let safe_title = title.replace('\'', "''");
        let ps = format!(
            r#"
Add-Type -AssemblyName System.Windows.Forms
$dlg = New-Object System.Windows.Forms.OpenFileDialog
$dlg.Title = '{title}'
$dlg.Filter = 'Executable (*.exe)|*.exe'
if ($dlg.ShowDialog() -eq [System.Windows.Forms.DialogResult]::OK) {{
    Write-Output $dlg.FileName
}}
"#,
            title = safe_title
        );
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-STA", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("打开文件选择框失败: {}", e))?;
        let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if path.is_empty() {
            return Ok(None);
        }
        return Ok(Some(path));
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = title;
        Err("文件选择框仅支持 Windows".to_string())
    }
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            subscription_url: String::new(),
            http_port: 17890,
            socks_port: 17891,
            api_port: 17892,
            pac_port: default_pac_port(),
            intercept_mode: InterceptMode::ProcessTree,
            selected_node: "AI-AUTO".to_string(),
            auto_sleep: false,
            auto_start_proxy: true,
            start_minimized: false,
            close_action: CloseAction::MinimizeToTray,
            block_udp_443: false,
            region_fallback_enabled: true,
            auth_mode_minutes: default_auth_mode_minutes(),
            apps: vec![
                ManagedApp {
                    id: "antigravity-desktop".to_string(),
                    name: "Antigravity".to_string(),
                    process_names: vec![
                        "Antigravity.exe".to_string(),
                        "agy.exe".to_string(),
                        "language_server_windows_x64.exe".to_string(),
                        "language_server.exe".to_string(),
                    ],
                    exe_path: detect_antigravity_desktop(),
                    is_msix: false,
                    enabled: true,
                    include_children: true,
                },
                ManagedApp {
                    id: "codex-desktop".to_string(),
                    name: "Codex".to_string(),
                    process_names: vec![
                        "Codex.exe".to_string(),
                        "ChatGPT.exe".to_string(),
                        "codex.exe".to_string(),
                    ],
                    exe_path: String::new(),
                    is_msix: true,
                    enabled: true,
                    include_children: true,
                },
                ManagedApp {
                    id: "claude-desktop".to_string(),
                    name: "Claude".to_string(),
                    process_names: vec![
                        "claude.exe".to_string(),
                        "Claude.exe".to_string(),
                    ],
                    exe_path: detect_claude_desktop(),
                    is_msix: false,
                    enabled: true,
                    include_children: true,
                },
            ],
        }
    }
}

pub fn refresh_detected_paths(settings: &mut AppSettings) {
    // Migrate old IDE/Cursor entries cleanly
    settings.apps.retain(|a| a.id != "cursor");
    for app in &mut settings.apps {
        if app.id == "antigravity" {
            app.id = "antigravity-desktop".to_string();
            app.name = "Antigravity".to_string();
        }
        if app.id == "antigravity-desktop"
            && !app
                .process_names
                .iter()
                .any(|p| p.eq_ignore_ascii_case("language_server.exe"))
        {
            // Antigravity 的 sidecar 进程实际叫 language_server.exe，老配置里写的
            // language_server_windows_x64.exe 匹配不到，会绕过代理直连。
            app.process_names.push("language_server.exe".to_string());
        }
        if !app.is_msix
            && (app.exe_path.trim().is_empty() || !PathBuf::from(&app.exe_path).exists())
        {
            if app.id == "antigravity-desktop" {
                app.exe_path = detect_antigravity_desktop();
            } else if app.id == "claude-desktop" {
                app.exe_path = detect_claude_desktop();
            }
        }
    }
    if !settings.apps.iter().any(|a| a.id == "claude-desktop") {
        settings.apps.push(ManagedApp {
            id: "claude-desktop".to_string(),
            name: "Claude".to_string(),
            process_names: vec!["claude.exe".to_string(), "Claude.exe".to_string()],
            exe_path: detect_claude_desktop(),
            is_msix: false,
            enabled: true,
            include_children: true,
        });
    }
}

pub fn data_dir() -> PathBuf {
    let base = dirs::config_dir().unwrap_or_else(|| PathBuf::from("."));
    let dir = base.join("NexusProxy");
    let _ = fs::create_dir_all(&dir);
    dir
}

pub fn settings_path() -> PathBuf {
    data_dir().join("settings.json")
}

pub fn load_settings() -> AppSettings {
    let path = settings_path();
    if let Ok(raw) = fs::read_to_string(&path) {
        if let Ok(mut parsed) = serde_json::from_str::<AppSettings>(&raw) {
            refresh_detected_paths(&mut parsed);
            return parsed;
        }
    }
    AppSettings::default()
}

pub fn save_settings_atomic(settings: &AppSettings) -> Result<(), String> {
    let path = settings_path();
    let tmp = data_dir().join("settings.json.tmp");
    let backup = data_dir().join("settings.json.bak");
    if path.exists() {
        let _ = fs::copy(&path, &backup);
    }
    let body = serde_json::to_string_pretty(settings).map_err(|e| e.to_string())?;
    fs::write(&tmp, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp, &path).map_err(|e| e.to_string())?;
    Ok(())
}

pub fn mask_url(url: &str) -> String {
    let trimmed = url.trim();
    if trimmed.is_empty() {
        return String::new();
    }
    if let Ok(parsed) = url::Url::parse(trimmed) {
        let host = parsed.host_str().unwrap_or("unknown");
        return format!("{}://{}/***", parsed.scheme(), host);
    }
    "***".to_string()
}
