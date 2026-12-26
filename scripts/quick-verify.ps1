param(
    [Parameter(Mandatory=$true)]
    [string]$SubscriptionUrl,
    [int]$HttpPort = 17890,
    [int]$SocksPort = 17891,
    [int]$ApiPort = 17892
)

$ErrorActionPreference = "Stop"
$mihomoPath = Join-Path $PSScriptRoot "..\src-tauri\binaries\mihomo.exe"
if (-not (Test-Path $mihomoPath)) {
    throw "未找到 $mihomoPath，请先运行 scripts/setup-env.ps1"
}

$workDir = Join-Path $env:TEMP "nexus_proxy_verify"
New-Item -ItemType Directory -Force -Path $workDir | Out-Null

$configYaml = @"
port: $HttpPort
socks-port: $SocksPort
allow-lan: false
mode: rule
log-level: info
external-controller: 127.0.0.1:$ApiPort
ipv6: false

proxy-providers:
  user-sub:
    type: http
    url: "$SubscriptionUrl"
    path: ./sub_cache.yaml
    interval: 3600
    header:
      User-Agent:
        - "clash-verge/v2.0.0"
    health-check:
      enable: true
      url: https://www.gstatic.com/generate_204
      interval: 300

proxy-groups:
  - name: AI-AUTO
    type: url-test
    use:
      - user-sub
    url: https://www.gstatic.com/generate_204
    interval: 300
    tolerance: 50

  - name: AI-PROXY
    type: select
    proxies:
      - AI-AUTO
    use:
      - user-sub

rules:
  - IP-CIDR,127.0.0.0/8,DIRECT,no-resolve
  - IP-CIDR,192.168.0.0/16,DIRECT,no-resolve
  - IP-CIDR,10.0.0.0/8,DIRECT,no-resolve
  - MATCH,AI-PROXY
"@

$configPath = Join-Path $workDir "config.yaml"
Set-Content -Path $configPath -Value $configYaml -Encoding UTF8

$proc = Start-Process -FilePath $mihomoPath -ArgumentList "-d `"$workDir`" -f `"$configPath`"" -PassThru -WindowStyle Hidden
Start-Sleep -Seconds 4

try {
    $ipRes = Invoke-RestMethod -Uri "https://ipinfo.io/json" -Proxy "http://127.0.0.1:$HttpPort" -TimeoutSec 10
    Write-Host "出口 IP: $($ipRes.ip) ($($ipRes.country) / $($ipRes.org))" -ForegroundColor Green
    $providerRes = Invoke-RestMethod -Uri "http://127.0.0.1:$ApiPort/providers/proxies/user-sub" -TimeoutSec 5
    Write-Host "已拉取节点数量: $($providerRes.proxies.Count)" -ForegroundColor Cyan
    Read-Host "按回车键结束测试"
} finally {
    if ($proc -and -not $proc.HasExited) {
        Stop-Process -Id $proc.Id -Force
    }
}
