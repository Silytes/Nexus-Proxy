mod config;
mod diagnostics;
mod interceptor;
mod mihomo;

use chrono::Local;
use config::{
    load_settings, mask_url, pick_exe_dialog, refresh_detected_paths, save_settings_atomic,
    AppSettings, InterceptMode, ManagedApp,
};
use diagnostics::{check_exit_ip as diag_exit_ip, run_service_diagnostics, DiagnosticItem, ExitIpInfo};
use interceptor::{
    apply_uwp_loopback_exemption, is_elevated, launch_managed_app, locate_proxybridge_cli,
    relaunch_as_admin, spawn_process_tree_interceptor,
};
use mihomo::{
    close_all_connections, fetch_nodes, force_refresh_provider, locate_mihomo_binary,
    select_proxy_node, spawn_mihomo, test_group_delays, ProxyNode,
};
use serde::{Deserialize, Serialize};
use std::process::Child;
use std::sync::Mutex;
use tauri::menu::{Menu, MenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{Manager, State, WindowEvent};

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
    pub active_node: String,
    pub masked_subscription: String,
    pub mihomo_binary_found: bool,
    pub proxybridge_binary_found: bool,
}

pub struct AppState {
    pub settings: Mutex<AppSettings>,
    pub mihomo_child: Mutex<Option<Child>>,
    pub interceptor_child: Mutex<Option<Child>>,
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
            if logs.len() > 200 {
                let drain = logs.len() - 200;
                logs.drain(0..drain);
            }
        }
    }

    fn build_status(&self) -> RuntimeStatus {
        let settings = self.settings.lock().unwrap().clone();
        let mihomo_running = self
            .mihomo_child
            .lock()
            .unwrap()
            .as_mut()
            .map(|c| c.try_wait().ok().flatten().is_none())
            .unwrap_or(false);
        let interceptor_running = self
            .interceptor_child
            .lock()
            .unwrap()
            .as_mut()
            .map(|c| c.try_wait().ok().flatten().is_none())
            .unwrap_or(false);

        RuntimeStatus {
            mihomo_running,
            interceptor_running,
            is_admin: is_elevated(),
            http_port: settings.http_port,
            socks_port: settings.socks_port,
            api_port: settings.api_port,
            active_node: settings.selected_node.clone(),
            masked_subscription: mask_url(&settings.subscription_url),
            mihomo_binary_found: locate_mihomo_binary().is_some(),
            proxybridge_binary_found: locate_proxybridge_cli().is_some(),
        }
    }
}

#[tauri::command]
fn get_settings(state: State<AppState>) -> AppSettings {
    state.settings.lock().unwrap().clone()
}

#[tauri::command]
fn save_settings(state: State<AppState>, settings: AppSettings) -> Result<AppSettings, String> {
    let sub_changed = state.settings.lock().unwrap().subscription_url != settings.subscription_url;
    save_settings_atomic(&settings)?;
    *state.settings.lock().unwrap() = settings.clone();
    state.log("INFO", format!("已保存配置 ({})", mask_url(&settings.subscription_url)));

    if sub_changed {
        let mut guard = state.mihomo_child.lock().unwrap();
        if let Some(mut old) = guard.take() {
            let _ = old.kill();
            if let Ok(new_child) = spawn_mihomo(&settings) {
                *guard = Some(new_child);
                state.log("INFO", "订阅已变更，Mihomo 已重载");
            }
        }
    }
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
fn pick_app_exe(state: State<AppState>, app_id: String) -> Result<AppSettings, String> {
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
    }
    Ok(settings)
}

#[tauri::command]
fn get_status(state: State<AppState>) -> RuntimeStatus {
    state.build_status()
}

#[tauri::command]
fn start_proxy(state: State<AppState>) -> Result<RuntimeStatus, String> {
    let settings = state.settings.lock().unwrap().clone();

    {
        let mut guard = state.mihomo_child.lock().unwrap();
        if guard.is_none() {
            let child = spawn_mihomo(&settings)?;
            *guard = Some(child);
            state.log(
                "INFO",
                format!("Mihomo 已启动 127.0.0.1:{}", settings.http_port),
            );
        }
    }

    if settings.intercept_mode == InterceptMode::ProcessTree {
        if is_elevated() {
            if let Ok(msg) = apply_uwp_loopback_exemption() {
                state.log("INFO", msg);
            }
        }
        let mut iguard = state.interceptor_child.lock().unwrap();
        if iguard.is_none() {
            match spawn_process_tree_interceptor(&settings) {
                Ok(Some(child)) => {
                    *iguard = Some(child);
                    state.log("INFO", "进程树接管已启动");
                }
                Ok(None) => state.log("WARN", "未检测到 ProxyBridge，已回退启动器模式"),
                Err(e) => state.log("WARN", e),
            }
        }
    }

    Ok(state.build_status())
}

#[tauri::command]
fn stop_proxy(state: State<AppState>) -> Result<RuntimeStatus, String> {
    if let Some(mut child) = state.interceptor_child.lock().unwrap().take() {
        let _ = child.kill();
    }
    if let Some(mut child) = state.mihomo_child.lock().unwrap().take() {
        let _ = child.kill();
    }
    state.log("INFO", "代理已停止");
    Ok(state.build_status())
}

#[tauri::command]
async fn reset_connections(state: State<'_, AppState>) -> Result<String, String> {
    let api_port = state.settings.lock().unwrap().api_port;
    close_all_connections(api_port).await?;
    state.log("INFO", "已清理旧连接并重新检测节点");
    Ok("连接已重置".to_string())
}

#[tauri::command]
fn request_admin_relaunch(state: State<AppState>, app_handle: tauri::AppHandle) -> Result<String, String> {
    state.log("INFO", "请求管理员重启");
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
    let app = settings
        .apps
        .iter()
        .find(|a| a.id == app_id)
        .ok_or_else(|| "未找到应用".to_string())?;
    let msg = launch_managed_app(app, &settings)?;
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
    state.settings.lock().unwrap().selected_node = active;
    Ok(nodes)
}

#[tauri::command]
async fn refresh_subscription(state: State<'_, AppState>) -> Result<Vec<ProxyNode>, String> {
    let api_port = state.settings.lock().unwrap().api_port;
    force_refresh_provider(api_port).await?;
    let (active, nodes) = fetch_nodes(api_port).await?;
    state.settings.lock().unwrap().selected_node = active;
    state.log("INFO", format!("订阅刷新完成，共 {} 个节点", nodes.len().saturating_sub(1)));
    Ok(nodes)
}

#[tauri::command]
async fn select_node(state: State<'_, AppState>, node_name: String) -> Result<String, String> {
    let api_port = state.settings.lock().unwrap().api_port;
    select_proxy_node(api_port, &node_name).await?;
    state.settings.lock().unwrap().selected_node = node_name.clone();
    state.log("INFO", format!("切换节点: {}", node_name));
    Ok(node_name)
}

#[tauri::command]
async fn test_all_nodes(state: State<'_, AppState>) -> Result<Vec<ProxyNode>, String> {
    let api_port = state.settings.lock().unwrap().api_port;
    test_group_delays(api_port).await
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

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let initial_settings = load_settings();
    let state = AppState {
        settings: Mutex::new(initial_settings),
        mihomo_child: Mutex::new(None),
        interceptor_child: Mutex::new(None),
        logs: Mutex::new(vec![LogEntry {
            timestamp: Local::now().format("%H:%M:%S").to_string(),
            level: "INFO".to_string(),
            message: "Nexus Proxy 已就绪".to_string(),
        }]),
    };

    tauri::Builder::default()
        .manage(state)
        .setup(|app| {
            let show_item = MenuItem::with_id(app, "tray_show", "显示主界面", true, None::<&str>)?;
            let quit_item =
                MenuItem::with_id(app, "tray_quit", "退出 Nexus Proxy", true, None::<&str>)?;
            let tray_menu = Menu::with_items(app, &[&show_item, &quit_item])?;
            let mut tray = TrayIconBuilder::new()
                .menu(&tray_menu)
                .show_menu_on_left_click(false)
                .tooltip("Nexus Proxy")
                .on_menu_event(|app, event| match event.id.as_ref() {
                    "tray_show" => show_main_window(app),
                    "tray_quit" => {
                        let state = app.state::<AppState>();
                        if let Some(mut child) = state.interceptor_child.lock().unwrap().take() {
                            let _ = child.kill();
                        }
                        if let Some(mut child) = state.mihomo_child.lock().unwrap().take() {
                            let _ = child.kill();
                        }
                        app.exit(0);
                    }
                    _ => {}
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
                tray = tray.icon(icon);
            }
            tray.build(app)?;
            Ok(())
        })
        .on_window_event(|window, event| {
            if let WindowEvent::CloseRequested { api, .. } = event {
                api.prevent_close();
                let _ = window.hide();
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
        .run(tauri::generate_context!())
        .expect("error while running Nexus Proxy");
}
