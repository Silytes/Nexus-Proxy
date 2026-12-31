export type InterceptMode = "process_tree" | "env_launcher";
export type CloseAction = "minimize_to_tray" | "quit";

export interface ManagedApp {
  id: string;
  name: string;
  process_names: string[];
  exe_path: string;
  is_msix: boolean;
  enabled: boolean;
  include_children: boolean;
}

export interface AppSettings {
  subscription_url: string;
  http_port: number;
  socks_port: number;
  api_port: number;
  pac_port: number;
  intercept_mode: InterceptMode;
  selected_node: string;
  auto_sleep: boolean;
  auto_start_proxy: boolean;
  start_minimized: boolean;
  close_action: CloseAction;
  block_udp_443: boolean;
  region_fallback_enabled: boolean;
  auth_mode_minutes: number;
  apps: ManagedApp[];
}

export interface RuntimeStatus {
  mihomo_running: boolean;
  interceptor_running: boolean;
  is_admin: boolean;
  http_port: number;
  socks_port: number;
  api_port: number;
  pac_port: number;
  active_node: string;
  preferred_node: string;
  fallback_active: boolean;
  masked_subscription: string;
  mihomo_binary_found: boolean;
  proxybridge_binary_found: boolean;
  network_online: boolean;
  proxy_healthy: boolean;
  testing: boolean;
  recovering: boolean;
  last_test_at: string | null;
  auth_mode_active: boolean;
  auth_mode_expires_at: number | null;
}

export interface ProxyNode {
  name: string;
  node_type: string;
  delay_ms: number | null;
  alive: boolean | null;
  tested: boolean;
  current_target: string | null;
  region: string | null;
}

export interface DiagnosticItem {
  service: string;
  target: string;
  ok: boolean;
  latency_ms: number | null;
  detail: string;
}

export interface ExitIpInfo {
  ip: string;
  country: string;
  org: string;
}

export interface LogEntry {
  timestamp: string;
  level: "INFO" | "WARN" | "ERROR";
  message: string;
}
