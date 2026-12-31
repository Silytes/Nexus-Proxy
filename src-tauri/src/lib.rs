mod config;
mod diagnostics;
mod interceptor;
mod mihomo;
mod pac;

use chrono::Local;
use config::{
    load_settings, mask_url, pick_exe_dialog, refresh_detected_paths, save_settings_atomic,
    validate_settings, AppSettings, CloseAction, InterceptMode, ManagedApp,
};
use diagnostics::{
    check_exit_ip as diag_exit_ip, run_service_diagnostics, DiagnosticItem, ExitIpInfo,
};
use interceptor::{
    apply_uwp_loopback_exemption, discover_new_app_children, is_elevated, launch_managed_app,
    locate_proxybridge_cli, relaunch_as_admin, spawn_process_tree_interceptor,
    stop_windivert_service,
};
use mihomo::{
    cleanup_orphan_binary, close_all_connections, fetch_nodes, flush_dns_cache,
    force_refresh_provider, kill_child_and_wait, locate_mihomo_binary, probe_direct_internet,
    probe_proxy_health, select_proxy_node, spawn_mihomo, test_group_delays, wait_for_api_ready,
    ProxyNode,
};
use pac::{restore_if_backup_exists, PacManager};
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::process::Child;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Mutex;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Manager, State, WindowEvent};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct LogEntry {
    pub timestamp: String,
    pub level: String,
    pub message: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RuntimeStatus {
    pub mihomo_running: bool,
    pub interceptor_running: bool,
    pub is_admin: bool,
    pub http_port: u16,
    pub socks_port: u16,
    pub api_port: u16,
    pub pac_port: u16,
    pub active_node: String,
    pub preferred_node: String,
    pub fallback_active: bool,
    pub masked_subscription: String,
    pub mihomo_binary_found: bool,
    pub proxybridge_binary_found: bool,
    pub network_online: bool,
    pub proxy_healthy: bool,
    pub testing: bool,
    pub recovering: bool,
    pub last_test_at: Option<String>,
    pub auth_mode_active: bool,
    pub auth_mode_expires_at: Option<u64>,
}

struct FlagGuard<'a>(&'a AtomicBool);
impl<'a> Drop for FlagGuard<'a> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::SeqCst);
    }
}

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    pub mihomo_child: Mutex<Option<Child>>,
    pub interceptor_child: Mutex<Option<Child>>,
    pub desired_running: AtomicBool,
    pub testing: AtomicBool,
    pub recovering: AtomicBool,
    pub network_online: AtomicBool,
    pub proxy_healthy: AtomicBool,
    pub last_test_at: Mutex<Option<String>>,
    pub nodes_cache: Mutex<Vec<ProxyNode>>,
    pub discovered_children: Mutex<HashSet<String>>,
    pub preferred_node: Mutex<String>,
    pub fallback_active_node: Mutex<Option<String>>,
    pub current_active_node: Mutex<String>,
    pub tray_icon: Mutex<Option<TrayIcon>>,
    pub tray_node_names: Mutex<Vec<String>>,
    pub pac_manager: PacManager,
    pub logs: Mutex<Vec<LogEntry>>,
}

impl AppState {
    fn log(&self, level: &str, msg: impl Into<String>) {
        if let Ok(mut logs) = self.logs.lock() {
            logs.push(LogEntry {
                timestamp: Local::now().format("%H:%M:%S").to_string(),
                level: level.to_string(),
                message: msg.into(),
            });
            if logs.len() > 250 {
                let drain = logs.len() - 250;
                logs.drain(0..drain);
            }
        }
    }

    fn is_mihomo_running(&self) -> bool {
        let mut guard = self.mihomo_child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            if child.try_wait().ok().flatten().is_none() {
                return true;
            }
        }
        *guard = None;
        false
    }

    fn is_interceptor_running(&self) -> bool {
        let mut guard = self.interceptor_child.lock().unwrap();
        if let Some(child) = guard.as_mut() {
            if child.try_wait().ok().flatten().is_none() {
                return true;
            }
        }
        *guard = None;
        false
    }

    fn build_status(&self) -> RuntimeStatus {
        let settings = self.settings.lock().unwrap().clone();
        let mihomo_running = self.is_mihomo_running();
        let interceptor_running = self.is_interceptor_running();
        let last_test_at = self.last_test_at.lock().unwrap().clone();
        let preferred_node = self.preferred_node.lock().unwrap().clone();
        let fallback_active = self.fallback_active_node.lock().unwrap().is_some();
        let active_node = self.current_active_node.lock().unwrap().clone();

        RuntimeStatus {
            mihomo_running,
            interceptor_running,
            is_admin: is_elevated(),
            http_port: settings.http_port,
            socks_port: settings.socks_port,
            api_port: settings.api_port,
            pac_port: settings.pac_port,
            active_node,
            preferred_node,
            fallback_active,
            masked_subscription: mask_url(&settings.subscription_url),
            mihomo_binary_found: locate_mihomo_binary().is_some(),
            proxybridge_binary_found: locate_proxybridge_cli().is_some(),
            network_online: self.network_online.load(Ordering::SeqCst),
            proxy_healthy: self.proxy_healthy.load(Ordering::SeqCst),
            testing: self.testing.load(Ordering::SeqCst),
            recovering: self.recovering.load(Ordering::SeqCst),
            last_test_at,
            auth_mode_active: self.pac_manager.is_active(),
            auth_mode_expires_at: self.pac_manager.expires_at(),
        }
    }
}

fn build_tray_menu(app: &AppHandle) -> Result<Menu<tauri::Wry>, tauri::Error> {
    let state = app.state::<AppState>();
    let status = state.build_status();
    let auth_minutes = state.settings.lock().unwrap().auth_mode_minutes;
    let nodes = state.nodes_cache.lock().unwrap().clone();

    let show_item = MenuItem::with_id(app, "tray_show", "显示主界面", true, None::<&str>)?;
    let toggle_proxy_label = if status.mihomo_running {
        "停止代理"
    } else {
        "开启代理"
    };
    let toggle_proxy_item =
        MenuItem::with_id(app, "tray_toggle_proxy", toggle_proxy_label, true, None::<&str>)?;

    let auth_label = if status.auth_mode_active {
        "退出登录授权模式".to_string()
    } else {
        format!("登录授权模式 ({}分钟)", auth_minutes)
    };
    let auth_item =
        MenuItem::with_id(app, "tray_toggle_auth", auth_label, true, None::<&str>)?;

    let sep1 = PredefinedMenuItem::separator(app)?;

    let auto_checked = if status.active_node == "AI-AUTO" {
        "✓ "
    } else {
        ""
    };
    let auto_item = MenuItem::with_id(
        app,
        "tray_node_auto",
        format!("{}自动选择（最低延迟）", auto_checked),
        status.mihomo_running,
        None::<&str>,
    )?;

    let mut submenu_items: Vec<Box<dyn tauri::menu::IsMenuItem<tauri::Wry>>> =
        vec![Box::new(auto_item)];

    let mut top_names = Vec::new();
    let candidates: Vec<ProxyNode> = nodes
        .into_iter()
        .filter(|n| n.name != "AI-AUTO")
        .take(5)
        .collect();
    for (idx, node) in candidates.iter().enumerate() {
        let prefix = if status.active_node == node.name {
            "✓ "
        } else {
            ""
        };
        let delay_txt = match (node.delay_ms, node.tested, node.alive) {
            (Some(ms), _, _) if ms > 0 && node.alive != Some(false) => format!("{} ms", ms),
            (_, true, Some(false)) => "超时".to_string(),
            _ => "--".to_string(),
        };
        let item = MenuItem::with_id(
            app,
            format!("tray_node_{}", idx),
            format!("{}{} · {}", prefix, node.name, delay_txt),
            status.mihomo_running,
            None::<&str>,
        )?;
        top_names.push(node.name.clone());
        submenu_items.push(Box::new(item));
    }
    *state.tray_node_names.lock().unwrap() = top_names;

    let item_refs: Vec<&dyn tauri::menu::IsMenuItem<tauri::Wry>> =
        submenu_items.iter().map(|b| b.as_ref()).collect();
    let nodes_submenu = Submenu::with_items(app, "切换节点", true, &item_refs)?;

    let test_item = MenuItem::with_id(
        app,
        "tray_test",
        if status.testing {
            "正在测速..."
        } else {
            "立即测速"
        },
        status.mihomo_running && !status.testing,
        None::<&str>,
    )?;
    let reset_item = MenuItem::with_id(
        app,
        "tray_reset",
        "重置连接",
        status.mihomo_running && !status.recovering,
        None::<&str>,
    )?;
    let sep2 = PredefinedMenuItem::separator(app)?;
    let quit_item = MenuItem::with_id(app, "tray_quit", "退出 Nexus Proxy", true, None::<&str>)?;

    Menu::with_items(
        app,
        &[
            &show_item,
            &toggle_proxy_item,
            &auth_item,
            &sep1,
            &nodes_submenu,
            &test_item,
            &reset_item,
            &sep2,
            &quit_item,
        ],
    )
}

fn rebuild_tray_menu(app: &AppHandle) {
    let state = app.state::<AppState>();
    let tray_opt = state.tray_icon.lock().unwrap().clone();
    if let Some(tray) = tray_opt {
        if let Ok(menu) = build_tray_menu(app) {
            let _ = tray.set_menu(Some(menu));
        }
    }
}

fn emit_status(app: &AppHandle) {
    let state = app.state::<AppState>();
    let _ = app.emit("status-updated", state.build_status());
    rebuild_tray_menu(app);
}

fn emit_nodes(app: &AppHandle, nodes: &[ProxyNode]) {
    let _ = app.emit("nodes-updated", nodes);
    rebuild_tray_menu(app);
}

fn stop_interceptor(state: &AppState) {
    if let Some(mut child) = state.interceptor_child.lock().unwrap().take() {
        kill_child_and_wait(&mut child);
    }
}

fn stop_mihomo(state: &AppState) {
    if let Some(mut child) = state.mihomo_child.lock().unwrap().take() {
        kill_child_and_wait(&mut child);
    }
}

fn ensure_mihomo_started(state: &AppState, settings: &AppSettings) -> Result<bool, String> {
    if state.is_mihomo_running() {
        return Ok(false);
    }
    if let Some(bin) = locate_mihomo_binary() {
        cleanup_orphan_binary(&bin);
    }
    let child = spawn_mihomo(settings)?;
    *state.mihomo_child.lock().unwrap() = Some(child);
    state.log(
        "INFO",
        format!("Mihomo 已启动 127.0.0.1:{}", settings.http_port),
    );
    Ok(true)
}

fn ensure_interceptor_started(state: &AppState, settings: &AppSettings) -> Result<bool, String> {
    if settings.intercept_mode != InterceptMode::ProcessTree {
        stop_interceptor(state);
        return Ok(false);
    }
    if state.is_interceptor_running() {
        return Ok(false);
    }
    if is_elevated() {
        if let Ok(msg) = apply_uwp_loopback_exemption() {
            state.log("INFO", msg);
        }
    }
    if let Some(cli) = locate_proxybridge_cli() {
        cleanup_orphan_binary(&cli);
    }
    let discovered = {
        let mut set = state.discovered_children.lock().unwrap();
        for name in discover_new_app_children(settings, &set) {
            set.insert(name.to_ascii_lowercase());
        }
        set.clone()
    };
    match spawn_process_tree_interceptor(settings, &discovered) {
        Ok(Some(child)) => {
            *state.interceptor_child.lock().unwrap() = Some(child);
            let quic_note = if settings.block_udp_443 {
                "，已屏蔽 UDP 443"
            } else {
                ""
            };
            state.log(
                "INFO",
                format!("进程树接管已启动 (ProxyBridge v4.4{})", quic_note),
            );
            Ok(true)
        }
        Ok(None) => {
            state.log("WARN", "未检测到 ProxyBridge 或无启用应用，已回退启动器模式");
            Ok(false)
        }
        Err(e) => {
            state.log("WARN", e.clone());
            Err(e)
        }
    }
}

fn start_proxy_internal(state: &AppState) -> Result<RuntimeStatus, String> {
    let settings = state.settings.lock().unwrap().clone();
    state.desired_running.store(true, Ordering::SeqCst);
    ensure_mihomo_started(state, &settings)?;
    let _ = ensure_interceptor_started(state, &settings);
    Ok(state.build_status())
}

fn stop_proxy_internal(state: &AppState) -> RuntimeStatus {
    state.desired_running.store(false, Ordering::SeqCst);
    state.proxy_healthy.store(false, Ordering::SeqCst);
    if state.pac_manager.stop() {
        state.log("INFO", "已关闭登录授权模式并还原系统代理");
    }
    stop_interceptor(state);
    stop_mihomo(state);
    if let Some(cli) = locate_proxybridge_cli() {
        cleanup_orphan_binary(&cli);
    }
    if let Some(bin) = locate_mihomo_binary() {
        cleanup_orphan_binary(&bin);
    }
    state.nodes_cache.lock().unwrap().clear();
    state.discovered_children.lock().unwrap().clear();
    *state.fallback_active_node.lock().unwrap() = None;
    state.log("INFO", "代理已停止");
    state.build_status()
}

fn apps_rules_signature(settings: &AppSettings) -> String {
    let parts: Vec<String> = settings
        .apps
        .iter()
        .filter(|a| a.enabled)
        .map(|a| format!("{}:{}", a.id, a.process_names.join(",")))
        .collect();
    format!(
        "{:?}|udp443={}|{}",
        settings.intercept_mode,
        settings.block_udp_443,
        parts.join(";")
    )
}

async fn apply_node_switch_only(
    api_port: u16,
    node_name: &str,
) -> Result<(), String> {
    select_proxy_node(api_port, node_name).await?;
    let _ = close_all_connections(api_port).await;
    Ok(())
}

/// Switches to a healthy node in the same region when the preferred node fails,
/// and switches back automatically once the preferred node recovers.
async fn evaluate_region_fallback(app: &AppHandle, nodes: &[ProxyNode]) {
    let (enabled, api_port, preferred, current_fallback) = {
        let state = app.state::<AppState>();
        let s = state.settings.lock().unwrap();
        let pref = state.preferred_node.lock().unwrap().clone();
        let fb = state.fallback_active_node.lock().unwrap().clone();
        (s.region_fallback_enabled, s.api_port, pref, fb)
    };

    if !enabled || preferred.is_empty() || preferred == "AI-AUTO" {
        return;
    }

    let Some(pref_node) = nodes.iter().find(|n| n.name == preferred) else {
        return;
    };

    let pref_healthy = pref_node.delay_ms.unwrap_or(0) > 0 && pref_node.alive == Some(true);
    let pref_failed = pref_node.tested && pref_node.alive == Some(false);

    if let Some(ref fb_name) = current_fallback {
        if pref_healthy {
            if apply_node_switch_only(api_port, &preferred).await.is_ok() {
                let state = app.state::<AppState>();
                *state.fallback_active_node.lock().unwrap() = None;
                *state.current_active_node.lock().unwrap() = preferred.clone();
                state.log(
                    "INFO",
                    format!("首选节点「{}」已恢复，已自动切回", preferred),
                );
            }
            return;
        }
        // Keep current fallback if it is still reachable.
        if let Some(fb_node) = nodes.iter().find(|n| n.name == *fb_name) {
            if fb_node.delay_ms.unwrap_or(0) > 0 && fb_node.alive == Some(true) {
                return;
            }
        }
    } else if !pref_failed {
        return;
    }

    let Some(ref target_region) = pref_node.region else {
        app.state::<AppState>().log(
            "WARN",
            format!("首选节点「{}」不可用，但未能识别地区，跳过同地区兜底", preferred),
        );
        return;
    };

    // `nodes` is already sorted with lowest-latency healthy nodes first.
    let replacement = nodes.iter().find(|n| {
        n.name != "AI-AUTO"
            && n.name != preferred
            && n.region.as_deref() == Some(target_region.as_str())
            && n.delay_ms.unwrap_or(0) > 0
            && n.alive == Some(true)
    });

    if let Some(backup) = replacement {
        if apply_node_switch_only(api_port, &backup.name).await.is_ok() {
            let state = app.state::<AppState>();
            *state.fallback_active_node.lock().unwrap() = Some(backup.name.clone());
            *state.current_active_node.lock().unwrap() = backup.name.clone();
            state.log(
                "WARN",
                format!(
                    "首选节点「{}」不可用，已同地区 ({}) 兜底至「{}」({} ms)",
                    preferred,
                    target_region,
                    backup.name,
                    backup.delay_ms.unwrap_or(0)
                ),
            );
        }
    } else {
        app.state::<AppState>().log(
            "WARN",
            format!(
                "首选节点「{}」不可用，且同地区 ({}) 暂无其他可用节点",
                preferred, target_region
            ),
        );
    }
}

async fn run_delay_test_internal(app: &AppHandle, reason: &str) -> Result<Vec<ProxyNode>, String> {
    let state = app.state::<AppState>();
    if state
        .testing
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok(state.nodes_cache.lock().unwrap().clone());
    }
    let _guard = FlagGuard(&state.testing);
    emit_status(app);

    let api_port = state.settings.lock().unwrap().api_port;
    let res = test_group_delays(api_port).await;
    match res {
        Ok((active, nodes)) => {
            let alive_count = nodes
                .iter()
                .filter(|n| {
                    n.name != "AI-AUTO" && n.delay_ms.unwrap_or(0) > 0 && n.alive == Some(true)
                })
                .count();
            let total_count = nodes.iter().filter(|n| n.name != "AI-AUTO").count();
            let now_ts = Local::now().format("%H:%M:%S").to_string();

            *state.nodes_cache.lock().unwrap() = nodes.clone();
            *state.last_test_at.lock().unwrap() = Some(now_ts);
            *state.current_active_node.lock().unwrap() = active;
            state.proxy_healthy.store(alive_count > 0, Ordering::SeqCst);

            let fastest = nodes
                .iter()
                .find(|n| {
                    n.name != "AI-AUTO" && n.delay_ms.unwrap_or(0) > 0 && n.alive == Some(true)
                })
                .map(|n| format!("{} ({} ms)", n.name, n.delay_ms.unwrap_or(0)))
                .unwrap_or_else(|| "无可用节点".to_string());
            state.log(
                if alive_count > 0 { "INFO" } else { "WARN" },
                format!(
                    "{}完成: {}/{} 可用，最快 {}",
                    reason, alive_count, total_count, fastest
                ),
            );

            evaluate_region_fallback(app, &nodes).await;
            emit_nodes(app, &nodes);
            drop(_guard);
            emit_status(app);
            Ok(nodes)
        }
        Err(e) => {
            state.proxy_healthy.store(false, Ordering::SeqCst);
            state.log("WARN", format!("{}失败: {}", reason, e));
            drop(_guard);
            emit_status(app);
            Err(e)
        }
    }
}

async fn recover_and_retest(app: &AppHandle, reason: &str) -> Result<String, String> {
    let state = app.state::<AppState>();
    if !state.is_mihomo_running() {
        if state.desired_running.load(Ordering::SeqCst) {
            let settings = state.settings.lock().unwrap().clone();
            let _ = ensure_mihomo_started(&state, &settings);
            let _ = ensure_interceptor_started(&state, &settings);
        } else {
            return Err("代理未运行".to_string());
        }
    }

    if state
        .recovering
        .compare_exchange(false, true, Ordering::SeqCst, Ordering::SeqCst)
        .is_err()
    {
        return Ok("正在恢复中，请稍候".to_string());
    }
    let _guard = FlagGuard(&state.recovering);
    emit_status(app);

    let api_port = state.settings.lock().unwrap().api_port;
    state.log("INFO", format!("开始恢复连接 ({})", reason));

    if !wait_for_api_ready(api_port, 8000).await {
        state.log("WARN", "Mihomo API 尚未就绪，跳过本次重置");
        drop(_guard);
        emit_status(app);
        return Err("Mihomo API 未就绪".to_string());
    }

    if let Err(e) = close_all_connections(api_port).await {
        state.log("WARN", e);
    }
    if let Err(e) = flush_dns_cache(api_port).await {
        state.log("WARN", e);
    }

    // Wait briefly so old sockets drain cleanly before probing nodes.
    tokio::time::sleep(Duration::from_millis(350)).await;

    let result = run_delay_test_internal(app, "恢复后测速").await;
    let summary = match result {
        Ok(nodes) => {
            let alive = nodes
                .iter()
                .filter(|n| {
                    n.name != "AI-AUTO" && n.delay_ms.unwrap_or(0) > 0 && n.alive == Some(true)
                })
                .count();
            if alive > 0 {
                format!("连接已重置，{} 个节点可用", alive)
            } else {
                "连接已重置，当前暂无可用节点".to_string()
            }
        }
        Err(e) => format!("连接已重置（测速提示: {}）", e),
    };

    drop(_guard);
    emit_status(app);
    Ok(summary)
}

async fn toggle_auth_mode_internal(app: &AppHandle) -> Result<RuntimeStatus, String> {
    let state = app.state::<AppState>();
    if state.pac_manager.is_active() {
        state.pac_manager.stop();
        state.log("INFO", "已关闭登录授权模式并还原系统代理");
        emit_status(app);
        return Ok(state.build_status());
    }

    if !state.is_mihomo_running() {
        return Err("请先开启代理再开启登录授权模式".to_string());
    }

    let (pac_port, http_port, minutes) = {
        let s = state.settings.lock().unwrap();
        (s.pac_port, s.http_port, s.auth_mode_minutes)
    };
    state.pac_manager.start(pac_port, http_port, minutes).await?;
    state.log(
        "INFO",
        format!(
            "已开启登录授权模式（{} 分钟后自动还原，仅代理登录与 AI 域名）",
            minutes
        ),
    );
    emit_status(app);
    Ok(state.build_status())
}

fn spawn_bootstrap_and_test(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let (api_port, saved_node) = {
            let state = app.state::<AppState>();
            let s = state.settings.lock().unwrap();
            let pref = state.preferred_node.lock().unwrap().clone();
            (s.api_port, pref)
        };

        let ready = wait_for_api_ready(api_port, 12000).await;
        if !ready {
            app.state::<AppState>()
                .log("WARN", "Mihomo API 启动超时，后台将持续监测");
            emit_status(&app);
            return;
        }

        // Wait briefly for subscription nodes to populate from cache or remote.
        for _ in 0..8 {
            if let Ok((active, nodes)) = fetch_nodes(api_port).await {
                if nodes.len() > 1 {
                    let state = app.state::<AppState>();
                    *state.nodes_cache.lock().unwrap() = nodes.clone();
                    *state.current_active_node.lock().unwrap() = active;
                    emit_nodes(&app, &nodes);
                    break;
                }
            }
            tokio::time::sleep(Duration::from_millis(700)).await;
        }

        // Restore previously selected preferred node when available.
        if !saved_node.is_empty() && saved_node != "AI-AUTO" {
            let exists = app
                .state::<AppState>()
                .nodes_cache
                .lock()
                .unwrap()
                .iter()
                .any(|n| n.name == saved_node);
            if exists && select_proxy_node(api_port, &saved_node).await.is_ok() {
                let state = app.state::<AppState>();
                *state.current_active_node.lock().unwrap() = saved_node;
                *state.fallback_active_node.lock().unwrap() = None;
            }
        }

        let online = probe_direct_internet().await;
        app.state::<AppState>()
            .network_online
            .store(online, Ordering::SeqCst);
        emit_status(&app);

        if online {
            let _ = run_delay_test_internal(&app, "启动自动测速").await;
        } else {
            app.state::<AppState>()
                .log("WARN", "当前未检测到可用网络，将在恢复联网后自动测速");
            emit_status(&app);
        }
    });
}

fn spawn_watchdog(app: AppHandle) {
    tauri::async_runtime::spawn(async move {
        let mut last_wall = SystemTime::now();
        let mut prev_online = probe_direct_internet().await;
        app.state::<AppState>()
            .network_online
            .store(prev_online, Ordering::SeqCst);
        let mut last_health_check = Instant::now();
        let mut last_recover = Instant::now() - Duration::from_secs(60);
        let mut last_mihomo_restart = Instant::now() - Duration::from_secs(60);
        let mut last_pb_restart = Instant::now() - Duration::from_secs(60);
        let mut last_child_sync = Instant::now() - Duration::from_secs(60);
        let mut consecutive_proxy_fails: u32 = 0;

        loop {
            tokio::time::sleep(Duration::from_secs(4)).await;

            // Auto-expire temporary PAC auth mode.
            let pac_expired = {
                let state = app.state::<AppState>();
                if let Some(exp) = state.pac_manager.expires_at() {
                    let now_secs = SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .map(|d| d.as_secs())
                        .unwrap_or(0);
                    now_secs >= exp
                } else {
                    false
                }
            };
            if pac_expired {
                let state = app.state::<AppState>();
                state.pac_manager.stop();
                state.log("INFO", "登录授权模式已到期，已自动还原系统代理");
                emit_status(&app);
            }

            let now_wall = SystemTime::now();
            let woke_from_sleep = now_wall
                .duration_since(last_wall)
                .map(|d| d > Duration::from_secs(15))
                .unwrap_or(false);
            last_wall = now_wall;

            let now_online = probe_direct_internet().await;
            let state = app.state::<AppState>();
            state.network_online.store(now_online, Ordering::SeqCst);

            let desired = state.desired_running.load(Ordering::SeqCst);
            let mut need_recover_reason: Option<&str> = None;

            if woke_from_sleep {
                state.log("INFO", "检测到系统从睡眠/休眠唤醒");
                consecutive_proxy_fails = 0;
                if desired && now_online {
                    need_recover_reason = Some("系统唤醒");
                }
            }

            if !prev_online && now_online {
                state.log("INFO", "检测到物理网络已恢复连接");
                consecutive_proxy_fails = 0;
                if desired {
                    // Allow DHCP and routing table to settle before resetting.
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    need_recover_reason = Some("网络恢复");
                }
            } else if prev_online && !now_online {
                state.log("WARN", "检测到网络断开");
                state.proxy_healthy.store(false, Ordering::SeqCst);
                consecutive_proxy_fails = 0;
                emit_status(&app);
            }
            prev_online = now_online;

            if !desired {
                continue;
            }

            // Guard Mihomo process lifetime.
            if !state.is_mihomo_running()
                && last_mihomo_restart.elapsed() > Duration::from_secs(10)
            {
                let settings = state.settings.lock().unwrap().clone();
                if !settings.subscription_url.trim().is_empty() {
                    last_mihomo_restart = Instant::now();
                    state.log("WARN", "检测到 Mihomo 意外退出，正在自动拉起...");
                    match ensure_mihomo_started(&state, &settings) {
                        Ok(_) => {
                            emit_status(&app);
                            spawn_bootstrap_and_test(app.clone());
                            continue;
                        }
                        Err(e) => {
                            state.log("ERROR", format!("自动拉起 Mihomo 失败: {}", e));
                        }
                    }
                }
            }

            // Guard ProxyBridge process lifetime when enabled in elevated ProcessTree mode.
            let settings_snapshot = state.settings.lock().unwrap().clone();
            if settings_snapshot.intercept_mode == InterceptMode::ProcessTree
                && is_elevated()
                && locate_proxybridge_cli().is_some()
                && !state.is_interceptor_running()
                && last_pb_restart.elapsed() > Duration::from_secs(20)
            {
                last_pb_restart = Instant::now();
                state.log("WARN", "检测到 ProxyBridge 退出，正在尝试恢复...");
                let _ = ensure_interceptor_started(&state, &settings_snapshot);
                emit_status(&app);
            }

            // Discover new in-directory descendant processes of managed apps.
            // Monotonically grown during the session so short-lived exits never restart
            // ProxyBridge, and filtered strictly to app install dirs + ignore list.
            if settings_snapshot.intercept_mode == InterceptMode::ProcessTree
                && state.is_interceptor_running()
                && last_child_sync.elapsed() > Duration::from_secs(10)
            {
                last_child_sync = Instant::now();
                let known = state.discovered_children.lock().unwrap().clone();
                let settings_for_scan = settings_snapshot.clone();
                let scan_res = tokio::task::spawn_blocking(move || {
                    discover_new_app_children(&settings_for_scan, &known)
                })
                .await;
                if let Ok(new_names) = scan_res {
                    if !new_names.is_empty() {
                        let summary = new_names.join(", ");
                        {
                            let mut set = state.discovered_children.lock().unwrap();
                            for name in new_names {
                                set.insert(name.to_ascii_lowercase());
                            }
                        }
                        state.log(
                            "INFO",
                            format!("检测到受管应用新子进程 ({})，刷新接管规则", summary),
                        );
                        let discovered_now = state.discovered_children.lock().unwrap().clone();
                        let settings_for_restart = settings_snapshot.clone();
                        let restart_app = app.clone();
                        let restart_res = tokio::task::spawn_blocking(move || {
                            let s = restart_app.state::<AppState>();
                            stop_interceptor(&s);
                            if let Some(cli) = locate_proxybridge_cli() {
                                cleanup_orphan_binary(&cli);
                            }
                            spawn_process_tree_interceptor(&settings_for_restart, &discovered_now)
                        })
                        .await;
                        match restart_res {
                            Ok(Ok(Some(child))) => {
                                *state.interceptor_child.lock().unwrap() = Some(child);
                            }
                            Ok(Ok(None)) => {}
                            Ok(Err(e)) => state.log("WARN", format!("刷新进程树接管失败: {}", e)),
                            Err(e) => state.log("WARN", format!("刷新进程树任务异常: {}", e)),
                        }
                        emit_status(&app);
                    }
                }
            }

            if let Some(reason) = need_recover_reason {
                if last_recover.elapsed() > Duration::from_secs(10) {
                    last_recover = Instant::now();
                    let _ = recover_and_retest(&app, reason).await;
                    last_health_check = Instant::now();
                    continue;
                }
            }

            // Periodic outbound proxy health check when physical network is up.
            if now_online
                && state.is_mihomo_running()
                && !state.testing.load(Ordering::SeqCst)
                && !state.recovering.load(Ordering::SeqCst)
                && last_health_check.elapsed() >= Duration::from_secs(20)
            {
                last_health_check = Instant::now();
                let ok = probe_proxy_health(settings_snapshot.http_port).await;
                if ok {
                    let prev_healthy = state.proxy_healthy.swap(true, Ordering::SeqCst);
                    consecutive_proxy_fails = 0;
                    if !prev_healthy {
                        state.log("INFO", "代理出网状态已恢复正常");
                        emit_status(&app);
                    }
                } else {
                    consecutive_proxy_fails += 1;
                    state.proxy_healthy.store(false, Ordering::SeqCst);
                    emit_status(&app);
                    if consecutive_proxy_fails >= 2
                        && last_recover.elapsed() > Duration::from_secs(30)
                    {
                        last_recover = Instant::now();
                        consecutive_proxy_fails = 0;
                        let _ = recover_and_retest(&app, "代理健康检查连续失败").await;
                    }
                }
            }
        }
    });
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> AppSettings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(
    app_handle: AppHandle,
    state: State<AppState>,
    settings: AppSettings,
) -> Result<AppSettings, String> {
    validate_settings(&settings)?;

    let (core_changed, rules_changed, pac_changed) = {
        let old = state.settings.lock().unwrap();
        let core = old.subscription_url != settings.subscription_url
            || old.http_port != settings.http_port
            || old.socks_port != settings.socks_port
            || old.api_port != settings.api_port;
        let rules = apps_rules_signature(&old) != apps_rules_signature(&settings);
        let pac = old.pac_port != settings.pac_port || old.http_port != settings.http_port;
        (core, rules, pac)
    };

    save_settings_atomic(&settings)?;
    *state.settings.lock().unwrap() = settings.clone();
    state.log(
        "INFO",
        format!("已保存配置 ({})", mask_url(&settings.subscription_url)),
    );

    if pac_changed && state.pac_manager.is_active() {
        state.pac_manager.stop();
        state.log("INFO", "端口已变更，已关闭当前登录授权模式并还原系统代理");
    }

    if core_changed && state.desired_running.load(Ordering::SeqCst) {
        state.discovered_children.lock().unwrap().clear();
        stop_interceptor(&state);
        stop_mihomo(&state);
        ensure_mihomo_started(&state, &settings)?;
        let _ = ensure_interceptor_started(&state, &settings);
        state.log("INFO", "核心配置已变更，Mihomo 已重载");
        spawn_bootstrap_and_test(app_handle.clone());
    } else if rules_changed && state.desired_running.load(Ordering::SeqCst) {
        state.discovered_children.lock().unwrap().clear();
        stop_interceptor(&state);
        let _ = ensure_interceptor_started(&state, &settings);
        state.log("INFO", "应用接管规则已热重载");
    }
    emit_status(&app_handle);
    Ok(settings)
}

#[tauri::command]
fn redetect_apps(state: State<AppState>) -> Result<AppSettings, String> {
    let mut settings = state.settings.lock().unwrap().clone();
    for app in &mut settings.apps {
        if !app.is_msix {
            app.exe_path.clear();
        }
    }
    refresh_detected_paths(&mut settings);
    save_settings_atomic(&settings)?;
    *state.settings.lock().unwrap() = settings.clone();
    state.log("INFO", "已重新扫描桌面应用路径");
    Ok(settings)
}

#[tauri::command]
fn pick_app_exe(
    app_handle: AppHandle,
    state: State<AppState>,
    app_id: String,
) -> Result<AppSettings, String> {
    let mut settings = state.settings.lock().unwrap().clone();
    let app = settings
        .apps
        .iter_mut()
        .find(|a| a.id == app_id)
        .ok_or_else(|| "未找到应用".to_string())?;
    let title = format!("选择 {} 主程序 (.exe)", app.name);
    if let Some(selected) = pick_exe_dialog(&title)? {
        app.exe_path = selected.clone();
        if let Some(file_name) = std::path::Path::new(&selected)
            .file_name()
            .and_then(|n| n.to_str())
        {
            if !app.process_names.iter().any(|p| p.eq_ignore_ascii_case(file_name)) {
                app.process_names.push(file_name.to_string());
            }
        }
        save_settings_atomic(&settings)?;
        *state.settings.lock().unwrap() = settings.clone();
        state.log("INFO", format!("已更新程序路径: {}", selected));
        if state.desired_running.load(Ordering::SeqCst) {
            state.discovered_children.lock().unwrap().clear();
            stop_interceptor(&state);
            let _ = ensure_interceptor_started(&state, &settings);
            emit_status(&app_handle);
        }
    }
    Ok(settings)
}

#[tauri::command]
fn get_status(state: State<AppState>) -> RuntimeStatus {
    state.build_status()
}

#[tauri::command]
fn start_proxy(app_handle: AppHandle, state: State<AppState>) -> Result<RuntimeStatus, String> {
    let st = start_proxy_internal(&state)?;
    emit_status(&app_handle);
    spawn_bootstrap_and_test(app_handle);
    Ok(st)
}

#[tauri::command]
fn stop_proxy(app_handle: AppHandle, state: State<AppState>) -> Result<RuntimeStatus, String> {
    let st = stop_proxy_internal(&state);
    emit_nodes(&app_handle, &[]);
    emit_status(&app_handle);
    Ok(st)
}

#[tauri::command]
async fn toggle_auth_mode(app_handle: AppHandle) -> Result<RuntimeStatus, String> {
    toggle_auth_mode_internal(&app_handle).await
}

#[tauri::command]
async fn reset_connections(app_handle: AppHandle) -> Result<String, String> {
    recover_and_retest(&app_handle, "手动重置").await
}

#[tauri::command]
fn request_admin_relaunch(
    state: State<AppState>,
    app_handle: tauri::AppHandle,
) -> Result<String, String> {
    state.log("INFO", "请求管理员重启");
    let _ = state.pac_manager.stop();
    stop_interceptor(&state);
    stop_mihomo(&state);
    relaunch_as_admin()?;
    app_handle.exit(0);
    Ok("正在重启".to_string())
}

#[tauri::command]
fn apply_uwp_loopback(state: State<AppState>) -> Result<String, String> {
    let res = apply_uwp_loopback_exemption()?;
    state.log("INFO", &res);
    Ok(res)
}

#[tauri::command]
fn launch_app_with_proxy(state: State<AppState>, app_id: String) -> Result<String, String> {
    let settings = state.settings.lock().unwrap().clone();
    let interceptor_active =
        settings.intercept_mode == InterceptMode::ProcessTree && state.is_interceptor_running();
    let app = settings
        .apps
        .iter()
        .find(|a| a.id == app_id)
        .ok_or_else(|| "未找到应用".to_string())?;
    let msg = launch_managed_app(app, &settings, interceptor_active)?;
    state.log("INFO", &msg);
    Ok(msg)
}

#[tauri::command]
fn add_custom_app(state: State<AppState>, app: ManagedApp) -> Result<AppSettings, String> {
    let mut settings = state.settings.lock().unwrap().clone();
    settings.apps.push(app);
    save_settings_atomic(&settings)?;
    *state.settings.lock().unwrap() = settings.clone();
    Ok(settings)
}

#[tauri::command]
async fn list_nodes(state: State<'_, AppState>) -> Result<Vec<ProxyNode>, String> {
    let api_port = state.settings.lock().unwrap().api_port;
    let (active, nodes) = fetch_nodes(api_port).await?;
    *state.current_active_node.lock().unwrap() = active;
    *state.nodes_cache.lock().unwrap() = nodes.clone();
    Ok(nodes)
}

#[tauri::command]
async fn refresh_subscription(app_handle: AppHandle) -> Result<Vec<ProxyNode>, String> {
    let api_port = app_handle.state::<AppState>().settings.lock().unwrap().api_port;
    force_refresh_provider(api_port).await?;
    let (active, nodes) = fetch_nodes(api_port).await?;
    {
        let state = app_handle.state::<AppState>();
        *state.current_active_node.lock().unwrap() = active;
        *state.nodes_cache.lock().unwrap() = nodes.clone();
        state.log(
            "INFO",
            format!("订阅刷新完成，共 {} 个节点", nodes.len().saturating_sub(1)),
        );
    }
    emit_nodes(&app_handle, &nodes);
    let tested = run_delay_test_internal(&app_handle, "订阅更新后测速")
        .await
        .unwrap_or(nodes);
    Ok(tested)
}

#[tauri::command]
async fn select_node(app_handle: AppHandle, node_name: String) -> Result<String, String> {
    let settings_to_save = {
        let state = app_handle.state::<AppState>();
        let api_port = state.settings.lock().unwrap().api_port;
        apply_node_switch_only(api_port, &node_name).await?;
        *state.preferred_node.lock().unwrap() = node_name.clone();
        *state.current_active_node.lock().unwrap() = node_name.clone();
        *state.fallback_active_node.lock().unwrap() = None;
        let mut s = state.settings.lock().unwrap();
        s.selected_node = node_name.clone();
        let cloned = s.clone();
        state.log("INFO", format!("切换节点并重置连接: {}", node_name));
        cloned
    };
    let _ = save_settings_atomic(&settings_to_save);
    emit_status(&app_handle);
    Ok(node_name)
}

#[tauri::command]
async fn test_all_nodes(app_handle: AppHandle) -> Result<Vec<ProxyNode>, String> {
    run_delay_test_internal(&app_handle, "手动测速").await
}

#[tauri::command]
async fn check_exit_ip(state: State<'_, AppState>) -> Result<ExitIpInfo, String> {
    let http_port = state.settings.lock().unwrap().http_port;
    diag_exit_ip(http_port).await
}

#[tauri::command]
async fn run_diagnostics(state: State<'_, AppState>) -> Result<Vec<DiagnosticItem>, String> {
    let http_port = state.settings.lock().unwrap().http_port;
    run_service_diagnostics(http_port).await
}

#[tauri::command]
fn get_logs(state: State<AppState>) -> Vec<LogEntry> {
    state.logs.lock().unwrap().clone()
}

#[tauri::command]
fn clear_logs(state: State<AppState>) {
    state.logs.lock().unwrap().clear();
}

fn show_main_window(app: &tauri::AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn handle_tray_menu_event(app: &AppHandle, event_id: &str) {
    match event_id {
        "tray_show" => show_main_window(app),
        "tray_toggle_proxy" => {
            let state = app.state::<AppState>();
            if state.is_mihomo_running() {
                let _ = stop_proxy_internal(&state);
                emit_nodes(app, &[]);
                emit_status(app);
            } else {
                match start_proxy_internal(&state) {
                    Ok(_) => {
                        emit_status(app);
                        spawn_bootstrap_and_test(app.clone());
                    }
                    Err(e) => {
                        state.log("WARN", e);
                        emit_status(app);
                    }
                }
            }
        }
        "tray_toggle_auth" => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                if let Err(e) = toggle_auth_mode_internal(&handle).await {
                    handle.state::<AppState>().log("WARN", e);
                    emit_status(&handle);
                }
            });
        }
        "tray_test" => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = run_delay_test_internal(&handle, "托盘测速").await;
            });
        }
        "tray_reset" => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = recover_and_retest(&handle, "托盘重置").await;
            });
        }
        "tray_node_auto" => {
            let handle = app.clone();
            tauri::async_runtime::spawn(async move {
                let _ = select_node(handle, "AI-AUTO".to_string()).await;
            });
        }
        "tray_quit" => {
            let state = app.state::<AppState>();
            stop_proxy_internal(&state);
            app.exit(0);
        }
        other if other.starts_with("tray_node_") => {
            if let Ok(idx) = other["tray_node_".len()..].parse::<usize>() {
                let node_name = app
                    .state::<AppState>()
                    .tray_node_names
                    .lock()
                    .unwrap()
                    .get(idx)
                    .cloned();
                if let Some(name) = node_name {
                    let handle = app.clone();
                    tauri::async_runtime::spawn(async move {
                        let _ = select_node(handle, name).await;
                    });
                }
            }
        }
        _ => {}
    }
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let initial_settings = load_settings();
    let has_subscription = !initial_settings.subscription_url.trim().is_empty();
    let auto_start_proxy = initial_settings.auto_start_proxy;
    let start_minimized = initial_settings.start_minimized;
    let initial_node = initial_settings.selected_node.clone();
    let state = AppState {
        settings: Mutex::new(initial_settings),
        mihomo_child: Mutex::new(None),
        interceptor_child: Mutex::new(None),
        desired_running: AtomicBool::new(false),
        testing: AtomicBool::new(false),
        recovering: AtomicBool::new(false),
        network_online: AtomicBool::new(true),
        proxy_healthy: AtomicBool::new(false),
        last_test_at: Mutex::new(None),
        nodes_cache: Mutex::new(Vec::new()),
        discovered_children: Mutex::new(HashSet::new()),
        preferred_node: Mutex::new(initial_node.clone()),
        fallback_active_node: Mutex::new(None),
        current_active_node: Mutex::new(initial_node),
        tray_icon: Mutex::new(None),
        tray_node_names: Mutex::new(Vec::new()),
        pac_manager: PacManager::new(),
        logs: Mutex::new(vec![LogEntry {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: "INFO".to_string(),
            message: "Nexus Proxy 已就绪".to_string(),
        }]),
    };

    tauri::Builder::default()
        .manage(state)
        .setup(move |app| {
            // Recover system proxy if a previous run terminated unexpectedly while PAC was active.
            if restore_if_backup_exists() {
                app.state::<AppState>()
                    .log("INFO", "检测到异常残留的系统代理备份，已自动还原");
            }

            if start_minimized {
                if let Some(window) = app.get_webview_window("main") {
                    let _ = window.hide();
                }
            }

            let handle = app.handle().clone();
            let tray_menu = build_tray_menu(&handle)?;
            let mut tray_builder = TrayIconBuilder::new()
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .tooltip("Nexus Proxy")
                .on_menu_event(|app, event| {
                    handle_tray_menu_event(app, event.id.as_ref());
                })
                .on_tray_icon_event(|tray, event| {
                    if let TrayIconEvent::Click {
                        button: MouseButton::Left,
                        button_state: MouseButtonState::Up,
                        ..
                    } = event
                    {
                        show_main_window(tray.app_handle());
                    }
                });
            if let Some(icon) = app.default_window_icon().cloned() {
                tray_builder = tray_builder.icon(icon);
            }
            let tray = tray_builder.build(app)?;
            *app.state::<AppState>().tray_icon.lock().unwrap() = Some(tray);

            if auto_start_proxy && has_subscription && locate_mihomo_binary().is_some() {
                let state = app.state::<AppState>();
                match start_proxy_internal(&state) {
                    Ok(_) => {
                        state.log("INFO", "启动时已自动开启代理，准备自动测速");
                        spawn_bootstrap_and_test(handle.clone());
                    }
                    Err(e) => {
                        state.log("WARN", format!("启动自动开启代理失败: {}", e));
                    }
                }
                emit_status(&handle);
            }
            spawn_watchdog(handle);
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                let close_action = window
                    .app_handle()
                    .state::<AppState>()
                    .settings
                    .lock()
                    .unwrap()
                    .close_action
                    .clone();
                if close_action == CloseAction::MinimizeToTray {
                    api.prevent_close();
                    let _ = window.hide();
                } else {
                    let state = window.app_handle().state::<AppState>();
                    stop_proxy_internal(&state);
                    window.app_handle().exit(0);
                }
            }
        })
        .invoke_handler(tauri::generate_handler![
            get_settings,
            save_settings,
            redetect_apps,
            pick_app_exe,
            get_status,
            start_proxy,
            stop_proxy,
            toggle_auth_mode,
            reset_connections,
            request_admin_relaunch,
            apply_uwp_loopback,
            launch_app_with_proxy,
            add_custom_app,
            list_nodes,
            refresh_subscription,
            select_node,
            test_all_nodes,
            check_exit_ip,
            run_diagnostics,
            get_logs,
            clear_logs,
        ])
        .build(tauri::generate_context!())
        .expect("error while running Nexus Proxy")
        .run(|_app_handle, event| {
            // 只在进程真正退出时卸载 WinDivert 驱动（否则 WinDivert64.sys 被锁，
            // 下次覆盖安装会失败）。运行期的 stop_interceptor（如进程树规则刷新）
            // 不能停驱动：卸载/重装驱动要十几秒，期间流量会直连。
            if let tauri::RunEvent::Exit = event {
                stop_windivert_service();
            }
        });
}
