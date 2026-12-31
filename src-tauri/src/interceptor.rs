use crate::config::{data_dir, AppSettings, ManagedApp};
use crate::mihomo::read_log_tail;
use serde_json::json;
use std::collections::HashSet;
use std::fs::{self, File};
use std::path::PathBuf;
use std::process::{Child, Command, Stdio};
use std::time::Duration;

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

/// System shells, terminals, IME components, and Nexus Proxy / proxy-core binaries
/// that must never be pulled into global process-name PROXY rules.
const IGNORED_CHILD_PROCESSES: &[&str] = &[
    "cmd.exe",
    "powershell.exe",
    "pwsh.exe",
    "conhost.exe",
    "openconsole.exe",
    "windowsterminal.exe",
    "explorer.exe",
    "svchost.exe",
    "runtimebroker.exe",
    "dllhost.exe",
    "rundll32.exe",
    "regsvr32.exe",
    "sc.exe",
    "net.exe",
    "net1.exe",
    "taskkill.exe",
    "wmic.exe",
    "findstr.exe",
    "where.exe",
    "whoami.exe",
    "ipconfig.exe",
    "ping.exe",
    "tracert.exe",
    "nslookup.exe",
    "chcp.com",
    "timeout.exe",
    "checknetisolation.exe",
    "smartscreen.exe",
    "searchhost.exe",
    "applicationframehost.exe",
    "sihost.exe",
    "taskhostw.exe",
    "werfault.exe",
    "qqpycloud.exe",
    "qqpyconfig.exe",
    "qqpyusercenter.exe",
    "sogoucloud.exe",
    "sgtool.exe",
    "chsime.exe",
    "ctfmon.exe",
    "textinputhost.exe",
    "imebroker.exe",
    "mihomo.exe",
    "nexus-proxy.exe",
    "proxybridge_cli.exe",
    "proxybridge.exe",
    "proxybridgesvc.exe",
];

fn is_ignored_process_name(name: &str) -> bool {
    let lower = name.trim().to_ascii_lowercase();
    IGNORED_CHILD_PROCESSES.iter().any(|&p| p == lower)
}

pub fn is_elevated() -> bool {
    #[cfg(target_os = "windows")]
    {
        let mut cmd = Command::new("net");
        cmd.arg("session").creation_flags(CREATE_NO_WINDOW);
        return cmd.output().map(|o| o.status.success()).unwrap_or(false);
    }
    #[cfg(not(target_os = "windows"))]
    {
        false
    }
}

/// Ensures the WinDivert service is not left in DISABLED state before starting ProxyBridge.
#[cfg(target_os = "windows")]
pub fn ensure_windivert_demand() {
    let mut qc = Command::new("sc.exe");
    qc.args(["qc", "WinDivert"]).creation_flags(CREATE_NO_WINDOW);
    let Ok(out) = qc.output() else {
        return;
    };
    let text = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
    if text.contains("DISABLED") {
        let mut cfg = Command::new("sc.exe");
        cfg.args(["config", "WinDivert", "start=", "demand"])
            .creation_flags(CREATE_NO_WINDOW);
        let _ = cfg.output();
    }
}

#[cfg(not(target_os = "windows"))]
pub fn ensure_windivert_demand() {}

/// Stops the WinDivert kernel driver service and waits strictly until STOPPED (or absent),
/// so `WinDivert64.sys` is unlocked before future upgrades or uninstalls.
pub fn stop_windivert_service() {
    #[cfg(target_os = "windows")]
    {
        let mut stop = Command::new("sc.exe");
        stop.args(["stop", "WinDivert"])
            .creation_flags(CREATE_NO_WINDOW);
        let _ = stop.output();

        for _ in 0..30 {
            let mut q = Command::new("sc.exe");
            q.args(["query", "WinDivert"])
                .creation_flags(CREATE_NO_WINDOW);
            let Ok(out) = q.output() else {
                break;
            };
            // Service does not exist (ERROR_SERVICE_DOES_NOT_EXIST = 1060).
            if out.status.code() == Some(1060) {
                return;
            }
            let stdout = String::from_utf8_lossy(&out.stdout).to_ascii_uppercase();
            if stdout.contains("STOPPED") || stdout.contains("1060") {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }

        let mut cfg = Command::new("sc.exe");
        cfg.args(["config", "WinDivert", "start=", "demand"])
            .creation_flags(CREATE_NO_WINDOW);
        let _ = cfg.output();
    }
}

pub fn relaunch_as_admin() -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        let exe_str = exe.to_string_lossy().replace('\'', "''");
        let ps = format!("Start-Process -FilePath '{}' -Verb RunAs", exe_str);
        Command::new("powershell.exe")
            .args(["-NoProfile", "-WindowStyle", "Hidden", "-Command", &ps])
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|e| format!("UAC 授权失败: {}", e))?;
        return Ok(());
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("仅支持 Windows".to_string())
    }
}

pub fn apply_uwp_loopback_exemption() -> Result<String, String> {
    #[cfg(target_os = "windows")]
    {
        let ps = r#"
$pkgs = Get-AppxPackage | Where-Object { $_.Name -match 'OpenAI|ChatGPT|Codex' }
if (-not $pkgs) { Write-Output 'NO_PKG'; exit 0 }
foreach ($p in $pkgs) {
    CheckNetIsolation.exe LoopbackExempt -a -n="$($p.PackageFamilyName)" | Out-Null
    Write-Output $p.PackageFamilyName
}
"#;
        let output = Command::new("powershell.exe")
            .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", ps])
            .creation_flags(CREATE_NO_WINDOW)
            .output()
            .map_err(|e| format!("回环豁免失败: {}", e))?;

        let stdout = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if !output.status.success() {
            return Err("需要管理员权限执行回环豁免".to_string());
        }
        if stdout == "NO_PKG" || stdout.is_empty() {
            return Ok("未检测到商店版 Codex".to_string());
        }
        return Ok("已放行 Codex 本地回环".to_string());
    }
    #[cfg(not(target_os = "windows"))]
    {
        Err("仅支持 Windows".to_string())
    }
}

pub fn locate_proxybridge_cli() -> Option<PathBuf> {
    let candidates = [
        std::env::current_exe().ok().and_then(|p| {
            p.parent()
                .map(|d| d.join("binaries").join("proxybridge").join("ProxyBridge_CLI.exe"))
        }),
        Some(PathBuf::from("src-tauri/binaries/proxybridge/ProxyBridge_CLI.exe")),
        Some(PathBuf::from("binaries/proxybridge/ProxyBridge_CLI.exe")),
    ];
    candidates.into_iter().flatten().find(|p| p.exists())
}

pub fn proxybridge_log_path() -> PathBuf {
    data_dir().join("proxybridge.log")
}

#[cfg(target_os = "windows")]
fn normalize_dir_prefix(path: &str) -> Option<String> {
    let trimmed = path.trim();
    if trimmed.is_empty() {
        return None;
    }
    let clean = trimmed.strip_prefix(r"\\?\").unwrap_or(trimmed);
    let parent = std::path::Path::new(clean).parent()?;
    let mut s = parent.to_string_lossy().to_ascii_lowercase().replace('/', "\\");
    if !s.ends_with('\\') {
        s.push('\\');
    }
    Some(s)
}

#[cfg(target_os = "windows")]
fn query_process_image_path(pid: u32) -> Option<String> {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{
        OpenProcess, QueryFullProcessImageNameW, PROCESS_QUERY_LIMITED_INFORMATION,
    };
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle == 0 {
            return None;
        }
        let mut buf = vec![0u16; 1024];
        let mut size = buf.len() as u32;
        let ok = QueryFullProcessImageNameW(handle, 0, buf.as_mut_ptr(), &mut size);
        CloseHandle(handle);
        if ok == 0 || size == 0 {
            return None;
        }
        Some(String::from_utf16_lossy(&buf[..size as usize]))
    }
}

/// Snapshot of the running process table: (pid, parent pid, exe name).
#[cfg(target_os = "windows")]
fn snapshot_processes() -> Vec<(u32, u32, String)> {
    use windows_sys::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
    use windows_sys::Win32::System::Diagnostics::ToolHelp::{
        CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W,
        TH32CS_SNAPPROCESS,
    };
    let mut out: Vec<(u32, u32, String)> = Vec::new();
    unsafe {
        let snap = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
        if snap == INVALID_HANDLE_VALUE {
            return out;
        }
        let mut entry: PROCESSENTRY32W = std::mem::zeroed();
        entry.dwSize = std::mem::size_of::<PROCESSENTRY32W>() as u32;
        if Process32FirstW(snap, &mut entry) != 0 {
            loop {
                let len = entry
                    .szExeFile
                    .iter()
                    .position(|&c| c == 0)
                    .unwrap_or(entry.szExeFile.len());
                let name = String::from_utf16_lossy(&entry.szExeFile[..len]);
                out.push((entry.th32ProcessID, entry.th32ParentProcessID, name));
                if Process32NextW(snap, &mut entry) == 0 {
                    break;
                }
            }
        }
        CloseHandle(snap);
    }
    out
}

/// Discovers new descendant process names that live strictly inside a managed app's
/// installation directory (so shells like cmd/powershell, IMEs like QQPYCloud, or CLI
/// tools spawned by the app never leak into global ProxyBridge rules).
pub fn discover_new_app_children(
    settings: &AppSettings,
    already_discovered: &HashSet<String>,
) -> Vec<String> {
    let mut newly_found: Vec<String> = Vec::new();
    #[cfg(target_os = "windows")]
    {
        let procs = snapshot_processes();
        let mut configured_lower: HashSet<String> = HashSet::new();
        for app in &settings.apps {
            if app.enabled {
                for name in &app.process_names {
                    let trimmed = name.trim();
                    if !trimmed.is_empty() {
                        configured_lower.insert(trimmed.to_ascii_lowercase());
                    }
                }
            }
        }

        let mut seen_new: HashSet<String> = HashSet::new();
        for app in &settings.apps {
            if !app.enabled || !app.include_children {
                continue;
            }
            let base_names: Vec<String> = app
                .process_names
                .iter()
                .map(|n| n.trim().to_ascii_lowercase())
                .filter(|n| !n.is_empty())
                .collect();

            let mut allowed_roots: Vec<String> = Vec::new();
            if let Some(root) = normalize_dir_prefix(&app.exe_path) {
                allowed_roots.push(root);
            }

            let mut frontier: Vec<u32> = Vec::new();
            let mut visited: HashSet<u32> = HashSet::new();
            for (pid, _, name) in &procs {
                let lower = name.to_ascii_lowercase();
                if base_names.iter().any(|n| n == &lower) && visited.insert(*pid) {
                    frontier.push(*pid);
                    // Also capture the live root directory (helps MSIX apps with empty exe_path).
                    if let Some(img) = query_process_image_path(*pid) {
                        if let Some(root) = normalize_dir_prefix(&img) {
                            if !allowed_roots.iter().any(|r| r == &root) {
                                allowed_roots.push(root);
                            }
                        }
                    }
                }
            }

            if allowed_roots.is_empty() {
                continue;
            }

            while let Some(pid) = frontier.pop() {
                for (cpid, ppid, name) in &procs {
                    if *ppid != pid || !visited.insert(*cpid) {
                        continue;
                    }
                    frontier.push(*cpid);
                    let lower = name.to_ascii_lowercase();
                    if is_ignored_process_name(&lower)
                        || configured_lower.contains(&lower)
                        || already_discovered.contains(&lower)
                        || seen_new.contains(&lower)
                    {
                        continue;
                    }
                    let Some(img_path) = query_process_image_path(*cpid) else {
                        continue;
                    };
                    let img_lower = img_path
                        .strip_prefix(r"\\?\")
                        .unwrap_or(&img_path)
                        .to_ascii_lowercase()
                        .replace('/', "\\");
                    let inside_app_dir = allowed_roots.iter().any(|root| img_lower.starts_with(root));
                    if inside_app_dir {
                        seen_new.insert(lower);
                        newly_found.push(name.clone());
                    }
                }
            }
        }
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (settings, already_discovered);
    }
    newly_found
}

/// Process-name list (joined with ';') written into the ProxyBridge profile.
/// Combines explicitly configured names with verified in-directory descendants discovered
/// during the current session (monotonically grown until stop/rule-change to avoid restarts).
pub fn profile_process_targets(
    settings: &AppSettings,
    discovered_children: &HashSet<String>,
) -> String {
    let mut seen: HashSet<String> = HashSet::new();
    let mut targets: Vec<String> = Vec::new();
    for app in &settings.apps {
        if app.enabled {
            for name in &app.process_names {
                let trimmed = name.trim();
                let lower = trimmed.to_ascii_lowercase();
                if !trimmed.is_empty()
                    && !is_ignored_process_name(&lower)
                    && seen.insert(lower)
                {
                    targets.push(trimmed.to_string());
                }
            }
        }
    }
    for name in discovered_children {
        let trimmed = name.trim();
        let lower = trimmed.to_ascii_lowercase();
        if !trimmed.is_empty() && !is_ignored_process_name(&lower) && seen.insert(lower) {
            targets.push(trimmed.to_string());
        }
    }
    targets.sort_by_key(|s| s.to_ascii_lowercase());
    targets.join(";")
}

/// Generates a ProxyBridge CLI v4.4.x compatible `.pbprofile` JSON file.
pub fn write_proxybridge_profile(
    settings: &AppSettings,
    discovered_children: &HashSet<String>,
) -> Result<Option<PathBuf>, String> {
    let joined_targets = profile_process_targets(settings, discovered_children);
    if joined_targets.is_empty() {
        return Ok(None);
    }
    let mut rules = vec![
        json!({
            "ProcessName": "mihomo.exe;nexus-proxy.exe;ProxyBridge_CLI.exe",
            "TargetHosts": "*",
            "TargetPorts": "*",
            "TargetDomains": "*",
            "Protocol": "BOTH",
            "Action": "DIRECT",
            "IsEnabled": true,
            "ProxyConfigId": "0"
        }),
        json!({
            "ProcessName": "*",
            "TargetHosts": "127.0.0.1;::1",
            "TargetPorts": "*",
            "TargetDomains": "*",
            "Protocol": "BOTH",
            "Action": "DIRECT",
            "IsEnabled": true,
            "ProxyConfigId": "0"
        }),
        json!({
            "ProcessName": "*",
            "TargetHosts": "*",
            "TargetPorts": "*",
            "TargetDomains": "localhost",
            "Protocol": "BOTH",
            "Action": "DIRECT",
            "IsEnabled": true,
            "ProxyConfigId": "0"
        }),
        json!({
            "ProcessName": "*",
            "TargetHosts": "192.168.*.*;10.*.*.*;172.16.*.*",
            "TargetPorts": "*",
            "TargetDomains": "*",
            "Protocol": "BOTH",
            "Action": "DIRECT",
            "IsEnabled": true,
            "ProxyConfigId": "0"
        }),
    ];

    if settings.block_udp_443 {
        rules.push(json!({
            "ProcessName": joined_targets,
            "TargetHosts": "*",
            "TargetPorts": "443",
            "TargetDomains": "*",
            "Protocol": "UDP",
            "Action": "BLOCK",
            "IsEnabled": true,
            "ProxyConfigId": "0"
        }));
    }

    rules.push(json!({
        "ProcessName": joined_targets,
        "TargetHosts": "*",
        "TargetPorts": "*",
        "TargetDomains": "*",
        "Protocol": "BOTH",
        "Action": "PROXY",
        "IsEnabled": true,
        "ProxyConfigId": "1"
    }));

    let profile = json!({
        "Version": "1.0",
        "LocalhostViaProxy": false,
        "DefaultProxyConfigId": "1",
        "IsTrafficLoggingEnabled": false,
        "ProxyConfigs": [
            {
                "Id": "1",
                "Type": "socks5",
                "Host": "127.0.0.1",
                "Port": settings.socks_port.to_string(),
                "Username": "",
                "Password": "",
                "SendDomainToProxy": true
            }
        ],
        "ProxyRules": rules
    });

    let profile_path = data_dir().join("proxybridge.pbprofile");
    let tmp_path = data_dir().join("proxybridge.pbprofile.tmp");
    let body = serde_json::to_string_pretty(&profile).map_err(|e| e.to_string())?;
    fs::write(&tmp_path, body).map_err(|e| e.to_string())?;
    fs::rename(&tmp_path, &profile_path).map_err(|e| e.to_string())?;
    Ok(Some(profile_path))
}

pub fn spawn_process_tree_interceptor(
    settings: &AppSettings,
    discovered_children: &HashSet<String>,
) -> Result<Option<Child>, String> {
    let Some(cli) = locate_proxybridge_cli() else {
        return Ok(None);
    };

    if !is_elevated() {
        return Err("需要管理员权限以开启进程树接管".to_string());
    }

    let Some(profile_path) = write_proxybridge_profile(settings, discovered_children)? else {
        return Ok(None);
    };

    ensure_windivert_demand();

    let log_file_path = proxybridge_log_path();
    let log_file = File::create(&log_file_path).ok();
    let stderr_file = log_file.as_ref().and_then(|f| f.try_clone().ok());

    let mut cmd = Command::new(&cli);
    cmd.arg("--profile")
        .arg(&profile_path)
        .arg("--verbose")
        .arg("1");
    if let Some(dir) = cli.parent() {
        cmd.current_dir(dir);
    }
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

    let mut child = cmd
        .spawn()
        .map_err(|e| format!("启动 ProxyBridge 失败: {}", e))?;

    // Verify it did not immediately fail on profile/DLL/driver errors.
    std::thread::sleep(Duration::from_millis(600));
    if let Ok(Some(exit)) = child.try_wait() {
        let tail = read_log_tail(&log_file_path, 4);
        let detail = if tail.is_empty() {
            format!("退出码 {}", exit)
        } else {
            tail
        };
        return Err(format!("ProxyBridge 启动后立即退出: {}", detail));
    }

    Ok(Some(child))
}

/// Launches a managed app. When `interceptor_active` is true, omits proxy env vars and
/// `--proxy-server` flags so the app never gets stuck with a dead localhost proxy port.
pub fn launch_managed_app(
    app: &ManagedApp,
    settings: &AppSettings,
    interceptor_active: bool,
) -> Result<String, String> {
    let http_proxy = format!("http://127.0.0.1:{}", settings.http_port);
    let no_proxy = "localhost,127.0.0.1,::1";

    if app.is_msix {
        #[cfg(target_os = "windows")]
        {
            let env_block = if interceptor_active {
                String::new()
            } else {
                format!(
                    "$env:HTTP_PROXY = '{p}'\n$env:HTTPS_PROXY = '{p}'\n$env:NO_PROXY = '{np}'\n",
                    p = http_proxy,
                    np = no_proxy
                )
            };
            let ps = format!(
                r#"
{env_block}$pkg = Get-AppxPackage | Where-Object {{ $_.Name -match 'OpenAI|ChatGPT|Codex' }} | Select-Object -First 1
if (-not $pkg) {{ throw '未找到已安装的 Codex 桌面端' }}
Start-Process "shell:AppsFolder\$($pkg.PackageFamilyName)!App"
"#,
                env_block = env_block
            );
            Command::new("powershell.exe")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("启动 Codex 失败: {}", e))?;
            return Ok(if interceptor_active {
                "已纯净启动 Codex（进程树透明接管）".to_string()
            } else {
                "已启动 Codex（启动器代理模式）".to_string()
            });
        }
        #[cfg(not(target_os = "windows"))]
        {
            return Err("仅支持 Windows".to_string());
        }
    }

    if app.exe_path.trim().is_empty() || !PathBuf::from(&app.exe_path).exists() {
        return Err(format!("未定位到 {}，请前往「应用」页点击「选择程序」", app.name));
    }

    let mut cmd = Command::new(&app.exe_path);
    if !interceptor_active {
        cmd.env("HTTP_PROXY", &http_proxy)
            .env("HTTPS_PROXY", &http_proxy)
            .env("NO_PROXY", no_proxy)
            .arg(format!("--proxy-server={}", http_proxy))
            .arg("--proxy-bypass-list=<-loopback>;localhost;127.0.0.1");
    }

    cmd.spawn()
        .map_err(|e| format!("启动 {} 失败: {}", app.name, e))?;

    Ok(if interceptor_active {
        format!("已纯净启动 {}（进程树透明接管）", app.name)
    } else {
        format!("已启动 {}（启动器代理模式）", app.name)
    })
}
