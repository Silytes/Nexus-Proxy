import { invoke } from "@tauri-apps/api/core";
import type {
  AppSettings,
  DiagnosticItem,
  ExitIpInfo,
  LogEntry,
  ManagedApp,
  ProxyNode,
  RuntimeStatus,
} from "./types";

export const api = {
  getSettings: () => invoke<AppSettings>("get_settings"),
  saveSettings: (settings: AppSettings) =>
    invoke<AppSettings>("save_settings", { settings }),
  redetectApps: () => invoke<AppSettings>("redetect_apps"),
  pickAppExe: (appId: string) => invoke<AppSettings>("pick_app_exe", { appId }),
  getStatus: () => invoke<RuntimeStatus>("get_status"),
  startProxy: () => invoke<RuntimeStatus>("start_proxy"),
  stopProxy: () => invoke<RuntimeStatus>("stop_proxy"),
  toggleAuthMode: () => invoke<RuntimeStatus>("toggle_auth_mode"),
  resetConnections: () => invoke<string>("reset_connections"),
  requestAdminRelaunch: () => invoke<string>("request_admin_relaunch"),
  applyUwpLoopback: () => invoke<string>("apply_uwp_loopback"),
  launchAppWithProxy: (appId: string) =>
    invoke<string>("launch_app_with_proxy", { appId }),
  addCustomApp: (app: ManagedApp) => invoke<AppSettings>("add_custom_app", { app }),
  listNodes: () => invoke<ProxyNode[]>("list_nodes"),
  refreshSubscription: () => invoke<ProxyNode[]>("refresh_subscription"),
  selectNode: (nodeName: string) => invoke<string>("select_node", { nodeName }),
  testAllNodes: () => invoke<ProxyNode[]>("test_all_nodes"),
  checkExitIp: () => invoke<ExitIpInfo>("check_exit_ip"),
  runDiagnostics: () => invoke<DiagnosticItem[]>("run_diagnostics"),
  getLogs: () => invoke<LogEntry[]>("get_logs"),
  clearLogs: () => invoke<void>("clear_logs"),
};
