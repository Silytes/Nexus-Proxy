# Nexus Proxy

Windows 轻量级 AI 桌面应用专用代理（支持 **Antigravity 桌面版**、**Codex 桌面版**、**Claude 桌面版**）。

- 不修改 Windows 系统代理，不开启 TUN，电脑其他软件完全直连。
- 首次管理员授权后启用进程树接管，覆盖主程序、后台服务、内部浏览器及终端子进程，同时放行 `127.0.0.1` 本地回环。
- 自动探测桌面/开始菜单快捷方式、注册表、运行中进程定位 Antigravity 与 Claude 桌面版，也支持手动点选 `.exe`。
- 内置断网重连自愈：网络恢复后自动清理 Mihomo 僵尸旧连接并恢复代理。

## 编译方式

### 方式一：GitHub Actions 自动编译（推荐）
推送到 GitHub 后，在 **Actions** 页面运行 **Build Windows Release**，自动生成 Windows `.exe` 安装包。

### 方式二：本机编译
```powershell
powershell -ExecutionPolicy Bypass -File scripts/setup-env.ps1
npm install
npm run tauri build
```

## 开源协议
- Nexus Proxy 源码：MIT License
- Mihomo Sidecar：GPL-3.0 License (https://github.com/MetaCubeX/mihomo)
- ProxyBridge：MIT License (https://github.com/InterceptSuite/ProxyBridge)
