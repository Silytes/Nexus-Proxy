use crate::config::{AppSettings, ManagedApp};
use std::path::PathBuf;
use std::process::{Child, Command};

#[cfg(target_os = "windows")]
use std::os::windows::process::CommandExt;

#[cfg(target_os = "windows")]
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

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

pub fn spawn_process_tree_interceptor(settings: &AppSettings) -> Result<Option<Child>, String> {
    let Some(cli) = locate_proxybridge_cli() else {
        return Ok(None);
    };

    if !is_elevated() {
        return Err("需要管理员权限以开启进程树接管".to_string());
    }

    let mut targets: Vec<String> = Vec::new();
    for app in &settings.apps {
        if app.enabled {
            targets.extend(app.process_names.iter().cloned());
        }
    }
    if targets.is_empty() {
        return Ok(None);
    }

    let mut cmd = Command::new(cli);
    cmd.arg("--proxy")
        .arg(format!("socks5://127.0.0.1:{}", settings.socks_port))
        .arg("--rule")
        .arg(format!("{}:*:*:TCP_UDP:PROXY", targets.join(",")))
        .arg("--rule")
        .arg("*:127.0.0.1:*:TCP_UDP:DIRECT");

    #[cfg(target_os = "windows")]
    {
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let child = cmd
        .spawn()
        .map_err(|e| format!("启动 ProxyBridge 失败: {}", e))?;
    Ok(Some(child))
}

pub fn launch_managed_app(app: &ManagedApp, settings: &AppSettings) -> Result<String, String> {
    let http_proxy = format!("http://127.0.0.1:{}", settings.http_port);
    let no_proxy = "localhost,127.0.0.1,::1";

    if app.is_msix {
        #[cfg(target_os = "windows")]
        {
            let ps = format!(
                r#"
$env:HTTP_PROXY = '{proxy}'
$env:HTTPS_PROXY = '{proxy}'
$env:NO_PROXY = '{no_proxy}'
$pkg = Get-AppxPackage | Where-Object {{ $_.Name -match 'OpenAI|ChatGPT|Codex' }} | Select-Object -First 1
if (-not $pkg) {{ throw '未找到已安装的 Codex 桌面端' }}
Start-Process "shell:AppsFolder\$($pkg.PackageFamilyName)!App"
"#,
                proxy = http_proxy,
                no_proxy = no_proxy
            );
            Command::new("powershell.exe")
                .args(["-NoProfile", "-ExecutionPolicy", "Bypass", "-Command", &ps])
                .creation_flags(CREATE_NO_WINDOW)
                .spawn()
                .map_err(|e| format!("启动 Codex 失败: {}", e))?;
            return Ok("已启动 Codex".to_string());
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
    cmd.env("HTTP_PROXY", &http_proxy)
        .env("HTTPS_PROXY", &http_proxy)
        .env("NO_PROXY", no_proxy)
        .arg(format!("--proxy-server={}", http_proxy))
        .arg("--proxy-bypass-list=<-loopback>;localhost;127.0.0.1");

    cmd.spawn()
        .map_err(|e| format!("启动 {} 失败: {}", app.name, e))?;

    Ok(format!("已启动 {}", app.name))
}
