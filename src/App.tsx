import { useEffect, useState } from "react";
import {
  Activity,
  AppWindow,
  FolderOpen,
  Globe,
  Play,
  Power,
  RefreshCw,
  RotateCcw,
  Server,
  ShieldCheck,
  Terminal,
  Wrench,
} from "lucide-react";
import { api } from "./api";
import type {
  AppSettings,
  DiagnosticItem,
  ExitIpInfo,
  LogEntry,
  ProxyNode,
  RuntimeStatus,
} from "./types";

type Tab = "dashboard" | "apps" | "proxies" | "diagnostics";

export default function App() {
  const [tab, setTab] = useState<Tab>("dashboard");
  const [settings, setSettings] = useState<AppSettings | null>(null);
  const [status, setStatus] = useState<RuntimeStatus | null>(null);
  const [nodes, setNodes] = useState<ProxyNode[]>([]);
  const [exitIp, setExitIp] = useState<ExitIpInfo | null>(null);
  const [diagnostics, setDiagnostics] = useState<DiagnosticItem[]>([]);
  const [logs, setLogs] = useState<LogEntry[]>([]);
  const [subInput, setSubInput] = useState("");
  const [busy, setBusy] = useState(false);
  const [loadingNodes, setLoadingNodes] = useState(false);
  const [toast, setToast] = useState<string | null>(null);

  const notify = (msg: string) => {
    setToast(msg);
    setTimeout(() => setToast(null), 2800);
  };

  const syncNodes = async () => {
    try {
      const list = await api.listNodes();
      setNodes(list);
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
      setSettings(s);
      setSubInput(s.subscription_url);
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

    // Auto-reset stale Mihomo connections when Windows regains network connectivity
    const handleOnline = () => {
      api.resetConnections().then(() => notify("网络已恢复，连接已重置")).catch(() => {});
    };
    window.addEventListener("online", handleOnline);

    return () => {
      clearInterval(timer);
      window.removeEventListener("online", handleOnline);
    };
  }, []);

  useEffect(() => {
    if (!status?.mihomo_running || nodes.length > 1) return;
    let attempts = 0;
    setLoadingNodes(true);
    const poll = setInterval(async () => {
      attempts += 1;
      const count = await syncNodes();
      if (count > 1 || attempts >= 8) {
        clearInterval(poll);
        setLoadingNodes(false);
      }
    }, 1500);
    return () => {
      clearInterval(poll);
      setLoadingNodes(false);
    };
  }, [status?.mihomo_running, nodes.length]);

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
        notify("代理已开启");
        await syncNodes();
      }
    } catch (err) {
      notify(String(err));
    } finally {
      setBusy(false);
      refreshAll();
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
      setSettings(updated);
      if (status?.mihomo_running) {
        const fresh = await api.refreshSubscription();
        setNodes(fresh);
        notify(`订阅已更新（共 ${Math.max(0, fresh.length - 1)} 个节点）`);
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

  const handleRefreshNodesOnly = async () => {
    setBusy(true);
    try {
      const fresh = await api.refreshSubscription();
      setNodes(fresh);
      notify(`已拉取 ${Math.max(0, fresh.length - 1)} 个节点`);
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
      setSettings(updated);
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
      setSettings(updated);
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
    const updated = await api.saveSettings({ ...settings, apps: nextApps });
    setSettings(updated);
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
      notify(`已切换: ${name}`);
      await refreshAll();
    } catch (err) {
      notify(String(err));
    }
  };

  const handleTestLatency = async () => {
    setBusy(true);
    try {
      const tested = await api.testAllNodes();
      setNodes(tested);
      notify("测速完成");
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
                  <button
                    className="btn"
                    onClick={() =>
                      api.resetConnections().then(notify).catch((e) => notify(String(e)))
                    }
                  >
                    <RotateCcw size={14} /> 重置连接
                  </button>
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
                </div>
                <div className="hero-port">
                  {status?.mihomo_running
                    ? `127.0.0.1:${status.http_port}`
                    : "未启动"}
                </div>
              </div>
              <div className="actions">
                <button className="btn" onClick={() => setTab("proxies")}>
                  {status?.active_node === "AI-AUTO"
                    ? "自动选择"
                    : status?.active_node || "选择节点"}
                </button>
              </div>
            </div>

            <div className="metrics-row">
              <div className="metric-card">
                <div className="metric-label">当前节点</div>
                <div className="metric-val">
                  {status?.active_node === "AI-AUTO"
                    ? "自动选择"
                    : status?.active_node || "--"}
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
                  {nodes.length > 0 ? `${Math.max(0, nodes.length - 1)} 个` : "--"}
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
                    onClick={() =>
                      api
                        .saveSettings({ ...settings, intercept_mode: "process_tree" })
                        .then(setSettings)
                    }
                  >
                    进程树接管
                  </button>
                  <button
                    className={`seg-btn ${settings.intercept_mode === "env_launcher" ? "active" : ""}`}
                    onClick={() =>
                      api
                        .saveSettings({ ...settings, intercept_mode: "env_launcher" })
                        .then(setSettings)
                    }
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
                  disabled={busy || !status?.mihomo_running}
                  onClick={handleRefreshNodesOnly}
                >
                  <RefreshCw size={14} /> 更新订阅
                </button>
                <button
                  className="btn btn-primary"
                  disabled={busy || !status?.mihomo_running}
                  onClick={handleTestLatency}
                >
                  测速
                </button>
              </div>
            </div>

            <div className="card">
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
                  保存
                </button>
              </div>
            </div>

            <div className="card">
              {loadingNodes && nodes.length <= 1 ? (
                <div className="empty-state">正在拉取订阅节点...</div>
              ) : nodes.length === 0 ? (
                <div className="empty-state">
                  {status?.mihomo_running ? "暂无节点，请点击右上角「更新订阅」" : "请先开启代理"}
                </div>
              ) : (
                <div className="node-grid">
                  {nodes.map((node) => (
                    <div
                      key={node.name}
                      className={`node-item ${
                        status?.active_node === node.name ? "selected" : ""
                      }`}
                      onClick={() => handleSelectNode(node.name)}
                    >
                      <div style={{ minWidth: 0 }}>
                        <div className="node-name">
                          {node.name === "AI-AUTO" ? "自动选择（最低延迟）" : node.name}
                        </div>
                        <div className="node-type">{node.node_type}</div>
                      </div>
                      <span
                        className={`badge ${
                          node.delay_ms && node.delay_ms < 350
                            ? "ok"
                            : node.delay_ms
                            ? "warn"
                            : "muted"
                        }`}
                      >
                        {node.delay_ms ? `${node.delay_ms} ms` : "--"}
                      </span>
                    </div>
                  ))}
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
      </main>

      {toast && <div className="toast">{toast}</div>}
    </div>
  );
}
