import { useEffect, useMemo, useState } from "react";
import { listen } from "@tauri-apps/api/event";
import {
  Activity,
  AppWindow,
  FolderOpen,
  Globe,
  KeyRound,
  Play,
  Power,
  RefreshCw,
  RotateCcw,
  Server,
  Settings,
  ShieldCheck,
  Terminal,
  Wrench,
} from "lucide-react";
import { api } from "./api";
import type {
  AppSettings,
  CloseAction,
  DiagnosticItem,
  ExitIpInfo,
  LogEntry,
  ProxyNode,
  RuntimeStatus,
} from "./types";

type Tab = "dashboard" | "apps" | "proxies" | "diagnostics" | "settings";

function sortNodes(list: ProxyNode[]): ProxyNode[] {
  return [...list].sort((a, b) => {
    if (a.name === "AI-AUTO" && b.name !== "AI-AUTO") return -1;
    if (b.name === "AI-AUTO" && a.name !== "AI-AUTO") return 1;

    const rank = (n: ProxyNode): [number, number] => {
      if (n.delay_ms && n.delay_ms > 0 && n.alive !== false) {
        return [0, n.delay_ms];
      }
      if (!n.tested) return [1, Number.MAX_SAFE_INTEGER];
      return [2, Number.MAX_SAFE_INTEGER];
    };

    const [ta, da] = rank(a);
    const [tb, db] = rank(b);
    if (ta !== tb) return ta - tb;
    if (da !== db) return da - db;
    return a.name.localeCompare(b.name);
  });
}

function getDelayBadge(node: ProxyNode): { cls: string; text: string } {
  if (node.delay_ms && node.delay_ms > 0 && node.alive !== false) {
    return {
      cls: node.delay_ms < 350 ? "ok" : "warn",
      text: `${node.delay_ms} ms`,
    };
  }
  if (node.tested && node.alive === false) {
    return { cls: "danger", text: "超时" };
  }
  return { cls: "muted", text: "--" };
}

function formatCountdown(expiresAt: number | null, nowSec: number): string {
  if (!expiresAt) return "";
  const remain = Math.max(0, expiresAt - nowSec);
  const m = Math.floor(remain / 60);
  const s = remain % 60;
  return `${String(m).padStart(2, "0")}:${String(s).padStart(2, "0")}`;
}

export default function App() {
  const [tab, setTab] = useState<Tab>("dashboard");
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [status, setStatus] = useState<RuntimeStatus | null>(null);
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  const [exitIp, setExitIp] = useState<ExitIpInfo | null>(null);
  const [diagnostics, setDiagnostics] = useState<DiagnosticItem[]>([]);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [subInput, setSubInput] = useState("");
  const [portDraft, setPortDraft] = useState({
    http_port: "17890",
    socks_port: "17891",
    api_port: "17892",
    pac_port: "17893",
  });
  const [nowSec, setNowSec] = useState(() => Math.floor(Date.now() / 1000));
  const [busy, setBusy] = useState(false);
  const [loadingNodes, setLoadingNodes] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const notify = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 3200);
  };

  const applyLoadedSettings = (s: AppSettings) => {
    setSettings(s);
    setSubInput(s.subscription_url);
    setPortDraft({
      http_port: String(s.http_port),
      socks_port: String(s.socks_port),
      api_port: String(s.api_port),
      pac_port: String(s.pac_port),
    });
  };

  const syncNodes = async () => {
    try {
      const list = await api.listNodes();
      setNodes(sortNodes(list));
      return list.length;
    } catch {
      return 0;
    }
  };

  const refreshAll = async () => {
    try {
      const [s, st, lg] = await Promise.all([
        api.getSettings(),
        api.getStatus(),
        api.getLogs(),
      ]);
      applyLoadedSettings(s);
      setStatus(st);
      setLogs(lg);
      if (st.mihomo_running) {
        await syncNodes();
      }
    } catch (err) {
      notify(`读取失败: ${String(err)}`);
    }
  };

  useEffect(() => {
    refreshAll();
    const timer = setInterval(() => {
      api.getStatus().then(setStatus).catch(() => {});
      api.getLogs().then(setLogs).catch(() => {});
    }, 4000);

    let unlistenStatus: (() => void) | undefined;
    let unlistenNodes: (() => void) | undefined;
    listen<RuntimeStatus>("status-updated", (event) => {
      setStatus(event.payload);
      api.getLogs().then(setLogs).catch(() => {});
    }).then((fn) => {
      unlistenStatus = fn;
    });
    listen<ProxyNode[]>("nodes-updated", (event) => {
      setNodes(sortNodes(event.payload));
      setLoadingNodes(false);
    }).then((fn) => {
      unlistenNodes = fn;
    });

    const handleOnline = () => {
      api.resetConnections().then(notify).catch(() => {});
    };
    window.addEventListener("online", handleOnline);

    return () => {
      clearInterval(timer);
      window.removeEventListener("online", handleOnline);
      unlistenStatus?.();
      unlistenNodes?.();
    };
  }, []);

  useEffect(() => {
    if (!status?.auth_mode_active) return;
    setNowSec(Math.floor(Date.now() / 1000));
    const tick = setInterval(() => setNowSec(Math.floor(Date.now() / 1000)), 1000);
    return () => clearInterval(tick);
  }, [status?.auth_mode_active]);

  useEffect(() => {
    if (!status?.mihomo_running || nodes.length > 1) return;
    let attempts = 0;
    setLoadingNodes(true);
    const poll = setInterval(async () => {
      attempts += 1;
      const count = await syncNodes();
      if (count > 1 || attempts >= 10) {
        clearInterval(poll);
        setLoadingNodes(false);
      }
    }, 1200);
    return () => {
      clearInterval(poll);
      setLoadingNodes(false);
    };
  }, [status?.mihomo_running, nodes.length]);

  const sortedNodes = useMemo(() => sortNodes(nodes), [nodes]);
  const autoNode = useMemo(
    () => sortedNodes.find((n) => n.name === "AI-AUTO") ?? null,
    [sortedNodes]
  );
  const realNodes = useMemo(
    () => sortedNodes.filter((n) => n.name !== "AI-AUTO"),
    [sortedNodes]
  );
  const aliveCount = useMemo(
    () =>
      realNodes.filter((n) => n.delay_ms && n.delay_ms > 0 && n.alive !== false)
        .length,
    [realNodes]
  );
  const hasTestedAny = useMemo(
    () => realNodes.some((n) => n.tested),
    [realNodes]
  );

  const healthBadge = useMemo(() => {
    if (!status?.mihomo_running) return null;
    if (status.recovering) return { cls: "warn", text: "正在恢复..." };
    if (status.testing) return { cls: "warn", text: "测速中..." };
    if (!status.network_online) return { cls: "danger", text: "网络中断" };
    if (status.proxy_healthy) return { cls: "ok", text: "网络正常" };
    return { cls: "warn", text: "等待连通" };
  }, [status]);

  const activeNodeDisplay = useMemo(() => {
    if (!status?.active_node) return "--";
    if (status.active_node === "AI-AUTO") {
      if (autoNode?.current_target) {
        return `自动 · ${autoNode.current_target}`;
      }
      return "自动选择";
    }
    if (status.fallback_active && status.preferred_node) {
      return `${status.active_node} (兜底)`;
    }
    return status.active_node;
  }, [status?.active_node, status?.fallback_active, status?.preferred_node, autoNode]);

  const updateSettings = async (patch: Partial<AppSettings>, tip?: string) => {
    if (!settings) return;
    setBusy(true);
    try {
      const updated = await api.saveSettings({ ...settings, ...patch });
      applyLoadedSettings(updated);
      if (tip) notify(tip);
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleToggleProxy = async () => {
    if (!status) return;
    setBusy(true);
    try {
      if (status.mihomo_running) {
        const next = await api.stopProxy();
        setStatus(next);
        setNodes([]);
        notify("代理已停止");
      } else {
        const next = await api.startProxy();
        setStatus(next);
        notify("代理已开启，正在自动测速");
        await syncNodes();
      }
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
      refreshAll();
    }
  };

  const handleToggleAuthMode = async () => {
    setBusy(true);
    try {
      const next = await api.toggleAuthMode();
      setStatus(next);
      if (next.auth_mode_active) {
        notify(
          `已开启登录授权模式（${settings?.auth_mode_minutes ?? 3} 分钟后自动还原，仅代理登录与 AI 域名）`
        );
      } else {
        notify("已关闭登录授权模式并还原系统代理");
      }
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleSaveAndRefreshSub = async () => {
    if (!settings) return;
    setBusy(true);
    try {
      const updated = await api.saveSettings({
        ...settings,
        subscription_url: subInput.trim(),
      });
      applyLoadedSettings(updated);
      if (status?.mihomo_running) {
        const fresh = await api.refreshSubscription();
        setNodes(sortNodes(fresh));
        notify(`订阅已更新并测速（共 ${Math.max(0, fresh.length - 1)} 个节点）`);
      } else {
        notify("订阅已保存");
      }
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
      refreshAll();
    }
  };

  const handleSavePorts = async () => {
    if (!settings) return;
    const parsed = {
      http_port: Number(portDraft.http_port),
      socks_port: Number(portDraft.socks_port),
      api_port: Number(portDraft.api_port),
      pac_port: Number(portDraft.pac_port),
    };
    if (
      Object.values(parsed).some(
        (p) => !Number.isInteger(p) || p < 1024 || p > 65535
      )
    ) {
      notify("端口必须为 1024–65535 之间的整数");
      return;
    }
    setBusy(true);
    try {
      const updated = await api.saveSettings({ ...settings, ...parsed });
      applyLoadedSettings(updated);
      notify(
        status?.mihomo_running ? "端口已保存并自动重载" : "端口已保存"
      );
      await refreshAll();
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRefreshNodesOnly = async () => {
    setBusy(true);
    try {
      const fresh = await api.refreshSubscription();
      setNodes(sortNodes(fresh));
      notify(`已拉取并测速 ${Math.max(0, fresh.length - 1)} 个节点`);
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRedetectApps = async () => {
    setBusy(true);
    try {
      const updated = await api.redetectApps();
      applyLoadedSettings(updated);
      notify("已完成应用路径扫描");
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handlePickExe = async (appId: string) => {
    try {
      const updated = await api.pickAppExe(appId);
      applyLoadedSettings(updated);
      notify("程序路径已更新");
    } catch (err) {
      notify(String(err));
    }
  };

  const handleToggleApp = async (appId: string) => {
    if (!settings) return;
    const nextApps = settings.apps.map((a) =>
      a.id === appId ? { ...a, enabled: !a.enabled } : a
    );
    await updateSettings({ apps: nextApps });
  };

  const handleLaunchApp = async (appId: string) => {
    setBusy(true);
    try {
      const msg = await api.launchAppWithProxy(appId);
      notify(msg);
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
      refreshAll();
    }
  };

  const handleSelectNode = async (name: string) => {
    try {
      await api.selectNode(name);
      notify(`已切换并重置连接: ${name === "AI-AUTO" ? "自动选择" : name}`);
      await refreshAll();
    } catch (err) {
      notify(String(err));
    }
  };

  const handleTestLatency = async () => {
    setBusy(true);
    try {
      const tested = await api.testAllNodes();
      setNodes(sortNodes(tested));
      const okCount = tested.filter(
        (n) => n.name !== "AI-AUTO" && n.delay_ms && n.delay_ms > 0 && n.alive !== false
      ).length;
      notify(`测速完成（${okCount}/${Math.max(0, tested.length - 1)} 可用，已按速度排序）`);
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const handleRunDiagnostics = async () => {
    setBusy(true);
    try {
      const [ip, res] = await Promise.all([
        api.checkExitIp().catch(() => null),
        api.runDiagnostics(),
      ]);
      setExitIp(ip);
      setDiagnostics(res);
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
    }
  };

  const isTesting = Boolean(busy || status?.testing || status?.recovering);
  const authCountdown = status?.auth_mode_active
    ? formatCountdown(status.auth_mode_expires_at, nowSec)
    : "";

  return (
    <div className="shell">
      <aside className="sidebar">
        <div className="brand">
          <div className="brand-mark">N</div>
          <span className="brand-name">Nexus Proxy</span>
        </div>

        <button
          className={`nav-item ${tab === "dashboard" ? "active" : ""}`}
          onClick={() => setTab("dashboard")}
        >
          <Activity size={17} /> 总览
        </button>
        <button
          className={`nav-item ${tab === "apps" ? "active" : ""}`}
          onClick={() => setTab("apps")}
        >
          <AppWindow size={17} /> 应用
        </button>
        <button
          className={`nav-item ${tab === "proxies" ? "active" : ""}`}
          onClick={() => setTab("proxies")}
        >
          <Server size={17} /> 节点
        </button>
        <button
          className={`nav-item ${tab === "diagnostics" ? "active" : ""}`}
          onClick={() => setTab("diagnostics")}
        >
          <Terminal size={17} /> 诊断
        </button>
        <button
          className={`nav-item ${tab === "settings" ? "active" : ""}`}
          onClick={() => setTab("settings")}
        >
          <Settings size={17} /> 设置
        </button>

        <div className="sidebar-status">
          <span className={`dot ${status?.mihomo_running ? "ok" : ""}`} />
          <span>{status?.is_admin ? "管理员模式" : "标准模式"}</span>
        </div>
      </aside>

      <main className="content">
        {status && !status.is_admin && settings?.intercept_mode === "process_tree" && (
          <div className="uac-bar">
            <span>进程树接管需首次管理员授权</span>
            <button
              className="btn btn-primary"
              onClick={() => api.requestAdminRelaunch().catch((e) => notify(String(e)))}
            >
              <ShieldCheck size={14} /> 授权重启
            </button>
          </div>
        )}

        {tab === "dashboard" && (
          <>
            <div className="topbar">
              <h2>总览</h2>
              <div className="actions">
                {status?.mihomo_running && (
                  <>
                    <button
                      className={`btn ${status.auth_mode_active ? "btn-primary" : ""}`}
                      disabled={busy}
                      onClick={handleToggleAuthMode}
                      title="临时仅代理 Google / OpenAI / Claude / GitHub 登录域名，国内网站与内网保持直连"
                    >
                      <KeyRound size={14} />
                      {status.auth_mode_active
                        ? `授权中 ${authCountdown}`
                        : `登录授权 (${settings?.auth_mode_minutes ?? 3}m)`}
                    </button>
                    <button
                      className="btn"
                      disabled={isTesting}
                      onClick={() =>
                        api.resetConnections().then(notify).catch((e) => notify(String(e)))
                      }
                    >
                      <RotateCcw size={14} className={status?.recovering ? "spin" : ""} />
                      {status?.recovering ? "恢复中..." : "重置连接"}
                    </button>
                  </>
                )}
                <button
                  className={`btn btn-lg ${status?.mihomo_running ? "btn-danger" : "btn-primary"}`}
                  disabled={busy}
                  onClick={handleToggleProxy}
                >
                  <Power size={15} />
                  {status?.mihomo_running ? "停止" : "开启代理"}
                </button>
              </div>
            </div>

            <div className="card hero">
              <div>
                <div className="hero-state">
                  <span className={`badge ${status?.mihomo_running ? "ok" : "muted"}`}>
                    {status?.mihomo_running ? "已连接" : "未连接"}
                  </span>
                  <span className={`badge ${status?.interceptor_running ? "ok" : "muted"}`}>
                    {status?.interceptor_running ? "进程树接管" : "启动器模式"}
                  </span>
                  {healthBadge && (
                    <span className={`badge ${healthBadge.cls}`}>
                      {healthBadge.text}
                    </span>
                  )}
                  {status?.auth_mode_active && (
                    <span className="badge ok">PAC 授权中 {authCountdown}</span>
                  )}
                </div>
                <div className="hero-port">
                  {status?.mihomo_running
                    ? `127.0.0.1:${status.http_port}`
                    : "未启动"}
                </div>
              </div>
              <div className="actions">
                <button className="btn" onClick={() => setTab("proxies")}>
                  {activeNodeDisplay}
                </button>
              </div>
            </div>

            <div className="metrics-row">
              <div className="metric-card">
                <div className="metric-label">当前节点</div>
                <div className="metric-val" title={activeNodeDisplay}>
                  {activeNodeDisplay}
                </div>
              </div>
              <div className="metric-card">
                <div className="metric-label">出口 IP</div>
                <div className="metric-val">
                  {exitIp ? `${exitIp.ip} (${exitIp.country})` : "--"}
                </div>
              </div>
              <div className="metric-card">
                <div className="metric-label">可用节点</div>
                <div className="metric-val">
                  {realNodes.length === 0
                    ? "--"
                    : hasTestedAny
                    ? `${aliveCount} / ${realNodes.length}`
                    : `${realNodes.length} 个`}
                </div>
              </div>
            </div>

            <div className="app-grid">
              {settings?.apps.map((app) => (
                <div className="app-card" key={app.id}>
                  <div className="app-card-top">
                    <span className="app-name">{app.name}</span>
                    <span className={`dot ${app.enabled ? "ok" : ""}`} />
                  </div>
                  <div className="actions" style={{ justifyContent: "space-between" }}>
                    <span className="app-tag">
                      {app.is_msix ? "MSIX" : app.exe_path ? "已就绪" : "未定位"}
                    </span>
                    <button
                      className="btn btn-primary"
                      disabled={busy}
                      onClick={() => handleLaunchApp(app.id)}
                    >
                      <Play size={13} /> 启动
                    </button>
                  </div>
                </div>
              ))}
            </div>
          </>
        )}

        {tab === "apps" && settings && (
          <>
            <div className="topbar">
              <h2>应用</h2>
              <div className="actions">
                <button className="btn" disabled={busy} onClick={handleRedetectApps}>
                  <RefreshCw size={14} /> 重新检测
                </button>
                <div className="segmented">
                  <button
                    className={`seg-btn ${settings.intercept_mode === "process_tree" ? "active" : ""}`}
                    onClick={() => updateSettings({ intercept_mode: "process_tree" })}
                  >
                    进程树接管
                  </button>
                  <button
                    className={`seg-btn ${settings.intercept_mode === "env_launcher" ? "active" : ""}`}
                    onClick={() => updateSettings({ intercept_mode: "env_launcher" })}
                  >
                    启动器模式
                  </button>
                </div>
              </div>
            </div>

            <div className="card">
              {settings.apps.map((app) => (
                <div className="app-row" key={app.id}>
                  <div style={{ display: "flex", alignItems: "center", gap: 10 }}>
                    <span className="app-name">{app.name}</span>
                    <span className="app-tag">
                      {app.is_msix ? "MSIX" : app.exe_path ? "已定位" : "未找到"}
                    </span>
                  </div>
                  <div className="actions">
                    {!app.is_msix && (
                      <button
                        className="btn"
                        onClick={() => handlePickExe(app.id)}
                      >
                        <FolderOpen size={13} /> 选择程序
                      </button>
                    )}
                    {app.is_msix && (
                      <button
                        className="btn"
                        onClick={() =>
                          api.applyUwpLoopback().then(notify).catch((e) => notify(String(e)))
                        }
                      >
                        <Wrench size={13} /> 回环豁免
                      </button>
                    )}
                    <button
                      className="btn"
                      disabled={busy}
                      onClick={() => handleLaunchApp(app.id)}
                    >
                      <Play size={13} /> 启动
                    </button>
                    <button
                      className={`switch ${app.enabled ? "on" : ""}`}
                      onClick={() => handleToggleApp(app.id)}
                      aria-label={app.name}
                    />
                  </div>
                </div>
              ))}
            </div>
          </>
        )}

        {tab === "proxies" && (
          <>
            <div className="topbar">
              <h2>节点</h2>
              <div className="actions">
                <button
                  className="btn"
                  disabled={isTesting || !status?.mihomo_running}
                  onClick={handleRefreshNodesOnly}
                >
                  <RefreshCw size={14} /> 更新订阅
                </button>
                <button
                  className="btn btn-primary"
                  disabled={isTesting || !status?.mihomo_running}
                  onClick={handleTestLatency}
                >
                  <RefreshCw size={14} className={status?.testing ? "spin" : ""} />
                  {status?.testing ? "测速中..." : "测速"}
                </button>
              </div>
            </div>

            <div className="card">
              <div className="node-meta-bar" style={{ marginBottom: 0 }}>
                <span>
                  订阅：{status?.masked_subscription || "未配置"}
                </span>
                <button className="btn" onClick={() => setTab("settings")}>
                  修改订阅 / 端口
                </button>
              </div>
            </div>

            <div className="card">
              {realNodes.length > 0 && (
                <div className="node-meta-bar">
                  <span>
                    已按延迟升序排序
                    {hasTestedAny ? ` · ${aliveCount}/${realNodes.length} 可用` : ""}
                    {settings?.region_fallback_enabled ? " · 同地区兜底已开" : ""}
                  </span>
                  <span>
                    {status?.testing
                      ? "正在测速..."
                      : status?.last_test_at
                      ? `上次测速: ${status.last_test_at}`
                      : "尚未测速"}
                  </span>
                </div>
              )}

              {loadingNodes && sortedNodes.length <= 1 ? (
                <div className="empty-state">正在拉取订阅节点...</div>
              ) : sortedNodes.length === 0 ? (
                <div className="empty-state">
                  {status?.mihomo_running ? "暂无节点，请点击右上角「更新订阅」" : "请先开启代理"}
                </div>
              ) : (
                <div className="node-grid">
                  {sortedNodes.map((node) => {
                    const badge = getDelayBadge(node);
                    const isActive = status?.active_node === node.name;
                    const isPreferred =
                      status?.fallback_active && status?.preferred_node === node.name;
                    const typeParts = [];
                    if (node.region) typeParts.push(node.region);
                    typeParts.push(
                      node.name === "AI-AUTO" && node.current_target
                        ? `URLTest · 当前: ${node.current_target}`
                        : node.node_type
                    );
                    if (isPreferred) typeParts.push("首选");
                    if (isActive && status?.fallback_active) typeParts.push("兜底中");
                    const subtitle = typeParts.join(" · ");
                    return (
                      <div
                        key={node.name}
                        className={`node-item ${isActive ? "selected" : ""}`}
                        onClick={() => handleSelectNode(node.name)}
                      >
                        <div style={{ minWidth: 0 }}>
                          <div className="node-name">
                            {node.name === "AI-AUTO"
                              ? "自动选择（最低延迟）"
                              : node.name}
                          </div>
                          <div className="node-type" title={subtitle}>
                            {subtitle}
                          </div>
                        </div>
                        <span className={`badge ${badge.cls}`} style={{ flexShrink: 0 }}>
                          {badge.text}
                        </span>
                      </div>
                    );
                  })}
                </div>
              )}
            </div>
          </>
        )}

        {tab === "diagnostics" && (
          <>
            <div className="topbar">
              <h2>诊断</h2>
              <div className="actions">
                <button
                  className="btn"
                  onClick={() => api.clearLogs().then(() => setLogs([]))}
                >
                  清空日志
                </button>
                <button
                  className="btn btn-primary"
                  disabled={busy}
                  onClick={handleRunDiagnostics}
                >
                  <Globe size={14} /> 检测
                </button>
              </div>
            </div>

            <div className="card">
              {diagnostics.length === 0 ? (
                <div className="empty-state">点击「检测」测试各服务连通性</div>
              ) : (
                diagnostics.map((d) => (
                  <div className="app-row" key={d.service}>
                    <span className="app-name">{d.service}</span>
                    <span className={`badge ${d.ok ? "ok" : "danger"}`}>
                      {d.ok ? `${d.latency_ms ?? 0} ms` : "失败"}
                    </span>
                  </div>
                ))
              )}
            </div>

            <div className="log-box">
              {logs.length === 0
                ? "暂无日志"
                : logs.map((l, idx) => (
                    <div key={idx}>
                      [{l.timestamp}] [{l.level}] {l.message}
                    </div>
                  ))}
            </div>
          </>
        )}

        {tab === "settings" && settings && (
          <>
            <div className="topbar">
              <h2>设置</h2>
            </div>

            <div className="card">
              <div className="setting-section-title">启动与窗口</div>
              <div className="setting-row">
                <div>
                  <div className="app-name">启动时自动开启代理</div>
                  <div className="setting-desc">打开软件时若已配置订阅，自动启动内核并测速</div>
                </div>
                <button
                  className={`switch ${settings.auto_start_proxy ? "on" : ""}`}
                  onClick={() =>
                    updateSettings(
                      { auto_start_proxy: !settings.auto_start_proxy },
                      settings.auto_start_proxy ? "已关闭启动自动开启代理" : "已开启启动自动开启代理"
                    )
                  }
                  aria-label="启动时自动开启代理"
                />
              </div>

              <div className="setting-row">
                <div>
                  <div className="app-name">启动后最小化到托盘</div>
                  <div className="setting-desc">打开软件后直接隐藏主窗口，后台托盘常驻</div>
                </div>
                <button
                  className={`switch ${settings.start_minimized ? "on" : ""}`}
                  onClick={() =>
                    updateSettings(
                      { start_minimized: !settings.start_minimized },
                      settings.start_minimized ? "下次启动将显示主窗口" : "下次启动将最小化到托盘"
                    )
                  }
                  aria-label="启动后最小化到托盘"
                />
              </div>

              <div className="setting-row">
                <div>
                  <div className="app-name">关闭窗口行为</div>
                  <div className="setting-desc">点击右上角关闭按钮时的操作</div>
                </div>
                <div className="segmented">
                  {(
                    [
                      ["minimize_to_tray", "最小化到托盘"],
                      ["quit", "直接退出"],
                    ] as [CloseAction, string][]
                  ).map(([val, label]) => (
                    <button
                      key={val}
                      className={`seg-btn ${settings.close_action === val ? "active" : ""}`}
                      onClick={() =>
                        updateSettings(
                          { close_action: val },
                          `关闭窗口行为已设为：${label}`
                        )
                      }
                    >
                      {label}
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="card">
              <div className="setting-section-title">网络与分流</div>
              <div className="setting-row">
                <div>
                  <div className="app-name">屏蔽受管应用 UDP 443（禁用 QUIC）</div>
                  <div className="setting-desc">避免 HTTP/3 超时回退 TCP 导致的 2–5 秒卡顿，即时热重载</div>
                </div>
                <button
                  className={`switch ${settings.block_udp_443 ? "on" : ""}`}
                  onClick={() =>
                    updateSettings(
                      { block_udp_443: !settings.block_udp_443 },
                      settings.block_udp_443 ? "已取消屏蔽 UDP 443" : "已屏蔽受管应用 UDP 443"
                    )
                  }
                  aria-label="屏蔽受管应用 UDP 443"
                />
              </div>

              <div className="setting-row">
                <div>
                  <div className="app-name">同地区节点故障转移</div>
                  <div className="setting-desc">固定节点不可用时自动切到同地区备选，恢复后切回</div>
                </div>
                <button
                  className={`switch ${settings.region_fallback_enabled ? "on" : ""}`}
                  onClick={() =>
                    updateSettings(
                      { region_fallback_enabled: !settings.region_fallback_enabled },
                      settings.region_fallback_enabled ? "已关闭同地区故障转移" : "已开启同地区故障转移"
                    )
                  }
                  aria-label="同地区节点故障转移"
                />
              </div>

              <div className="setting-row">
                <div>
                  <div className="app-name">登录授权模式时长</div>
                  <div className="setting-desc">临时 PAC 仅代理登录与 AI 域名，到期自动还原系统代理</div>
                </div>
                <div className="segmented">
                  {[1, 3, 5, 10].map((m) => (
                    <button
                      key={m}
                      className={`seg-btn ${settings.auth_mode_minutes === m ? "active" : ""}`}
                      onClick={() => updateSettings({ auth_mode_minutes: m }, `授权时长已设为 ${m} 分钟`)}
                    >
                      {m} 分钟
                    </button>
                  ))}
                </div>
              </div>
            </div>

            <div className="card">
              <div className="setting-section-title">订阅地址</div>
              <div style={{ display: "flex", gap: 10 }}>
                <input
                  className="input"
                  type="password"
                  placeholder="粘贴订阅地址（支持 Clash / 通用订阅）"
                  value={subInput}
                  onChange={(e) => setSubInput(e.target.value)}
                />
                <button
                  className="btn btn-primary"
                  style={{ whiteSpace: "nowrap" }}
                  disabled={busy}
                  onClick={handleSaveAndRefreshSub}
                >
                  保存并更新
                </button>
              </div>
            </div>

            <div className="card">
              <div className="setting-section-title">自定义端口（1024–65535，互不冲突）</div>
              <div className="port-grid">
                <label className="port-field">
                  <span>HTTP 代理</span>
                  <input
                    className="input"
                    type="number"
                    min={1024}
                    max={65535}
                    value={portDraft.http_port}
                    onChange={(e) =>
                      setPortDraft((p) => ({ ...p, http_port: e.target.value }))
                    }
                  />
                </label>
                <label className="port-field">
                  <span>SOCKS5 代理</span>
                  <input
                    className="input"
                    type="number"
                    min={1024}
                    max={65535}
                    value={portDraft.socks_port}
                    onChange={(e) =>
                      setPortDraft((p) => ({ ...p, socks_port: e.target.value }))
                    }
                  />
                </label>
                <label className="port-field">
                  <span>Mihomo API</span>
                  <input
                    className="input"
                    type="number"
                    min={1024}
                    max={65535}
                    value={portDraft.api_port}
                    onChange={(e) =>
                      setPortDraft((p) => ({ ...p, api_port: e.target.value }))
                    }
                  />
                </label>
                <label className="port-field">
                  <span>PAC 授权服务</span>
                  <input
                    className="input"
                    type="number"
                    min={1024}
                    max={65535}
                    value={portDraft.pac_port}
                    onChange={(e) =>
                      setPortDraft((p) => ({ ...p, pac_port: e.target.value }))
                    }
                  />
                </label>
              </div>
              <div style={{ display: "flex", justifyContent: "flex-end", marginTop: 12 }}>
                <button
                  className="btn btn-primary"
                  disabled={busy}
                  onClick={handleSavePorts}
                >
                  保存端口并重载
                </button>
              </div>
            </div>
          </>
        )}
      </main>

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
