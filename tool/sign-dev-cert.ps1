#!/usr/bin/env pwsh
<#
.SYNOPSIS
  生成本地代码签名证书（自签），并把公钥导入「当前用户」的信任区。

.DESCRIPTION
  目的：让本机 / 家人的电脑在装 ColaNasOs 时，UAC 显示「ColaNasOs」而不是「未知发布者」。

  做三件事（都可重复执行，已有就复用）：
    1. 在 `Cert:\CurrentUser\My` 里建一张代码签名证书（10 年有效，可导出）；
    2. 导出 `colanas-codesign.pfx`（带密码）与 `colanas-codesign.cer` 到 .devcert/；
    3. 把 .cer 导入 `Cert:\CurrentUser\Root` 与 `Cert:\CurrentUser\TrustedPublisher`。

  为什么用「当前用户」而不是「本地计算机」：
    不需要管理员权限，对"这台电脑的这个用户"同样生效。

  注意：
    · `.devcert/` 已在 .gitignore 里，私钥绝不能入库；
    · 别的电脑要显示发布者名，得把 `colanas-codesign.cer` 发过去，双击导入「受信任的根证书颁发机构」；
    · 想要"谁装都认"，得用公共 CA 证书（SignPath Foundation 对开源项目免费，见 docs）。

.PARAMETER Subject
  证书主题，决定 UAC 里显示的发布者名。默认 `CN=ColaNasOs`。

.PARAMETER Years
  有效期（年），默认 10。

.PARAMETER Dir
  证书与配置的输出目录，默认仓库根的 `.devcert`。

.PARAMETER Force
  已有证书也重新生成（会让旧包上的签名失效，需要重打）。

.EXAMPLE
  pwsh -File tool/sign-dev-cert.ps1
  pwsh -File tool/sign-dev-cert.ps1 -Subject "CN=ColaNasOs" -Years 10
#>
[CmdletBinding()]
param(
  [string]$Subject = 'CN=ColaNasOs',
  [int]$Years = 10,
  [string]$Dir = '.devcert',
  [switch]$Force
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent $PSScriptRoot
$dir = if ([System.IO.Path]::IsPathRooted($Dir)) { $Dir } else { Join-Path $root $Dir }
$pfx = Join-Path $dir 'colanas-codesign.pfx'
$cer = Join-Path $dir 'colanas-codesign.cer'
$manifestPath = Join-Path $dir 'sign.json'

New-Item -ItemType Directory -Force -Path $dir | Out-Null

function Write-Step($msg) { Write-Host "[cert] $msg" }

# ---------------------------------------------------------------- 1. 证书本体
$reuse = (-not $Force) -and (Test-Path $pfx) -and (Test-Path $manifestPath)
if ($reuse) {
  $manifest = Get-Content $manifestPath -Raw | ConvertFrom-Json
  $cert = Get-Item "Cert:\CurrentUser\My\$($manifest.thumbprint)" -ErrorAction SilentlyContinue
  if (-not $cert) {
    Write-Step "manifest 里的证书已不在证书库（重装系统/删掉了？），重新生成"
    $reuse = $false
  }
}

if ($reuse) {
  Write-Step "复用已有证书 $($cert.Thumbprint)（$($cert.Subject)）"
  $password = $manifest.password
} else {
  Write-Step "生成代码签名证书：$Subject（$Years 年）"
  $cert = New-SelfSignedCertificate `
    -Type CodeSigningCert `
    -Subject $Subject `
    -KeyUsage DigitalSignature `
    -KeyExportPolicy Exportable `
    -KeyLength 2048 `
    -HashAlgorithm SHA256 `
    -CertStoreLocation 'Cert:\CurrentUser\My' `
    -NotAfter (Get-Date).AddYears($Years)

  # 随机口令，只落在 .devcert/sign.json（已 gitignore）
  $bytes = New-Object byte[] 24
  [System.Security.Cryptography.RandomNumberGenerator]::Create().GetBytes($bytes)
  $password = [Convert]::ToBase64String($bytes)

  $sec = ConvertTo-SecureString -String $password -AsPlainText -Force
  Export-PfxCertificate -Cert $cert -FilePath $pfx -Password $sec -ChainOption EndEntityCertOnly | Out-Null
  Export-Certificate -Cert $cert -FilePath $cer | Out-Null

  @{
    subject    = $Subject
    thumbprint = $cert.Thumbprint
    password   = $password
    pfx        = $pfx
    cer        = $cer
    created    = (Get-Date).ToString('s')
  } | ConvertTo-Json -Depth 3 | Set-Content $manifestPath -Encoding utf8
  Write-Step "已导出 $pfx / $cer"
}

# ---------------------------------------------------------------- 2. 本机信任
# 用 X509Store 直接写库，不用 `Import-Certificate`：
#   后者往「受信任的根证书颁发机构」写时会弹一个「你即将安装来自某个 CA 的证书」的
#   GUI 确认框，在脚本 / CI 里会一直挂住（第一次就踩了这个坑）。
function Ensure-Trusted([string]$storeName) {
  $store = New-Object System.Security.Cryptography.X509Certificates.X509Store(
    $storeName, [System.Security.Cryptography.X509Certificates.StoreLocation]::CurrentUser)
  $store.Open([System.Security.Cryptography.X509Certificates.OpenFlags]::ReadWrite)
  try {
    $hit = $store.Certificates | Where-Object { $_.Thumbprint -eq $cert.Thumbprint }
    if ($hit) {
      Write-Step "$storeName 已信任"
      return
    }
    $pub = New-Object System.Security.Cryptography.X509Certificates.X509Certificate2($cer)
    $store.Add($pub)
    Write-Step "$storeName 已导入"
  } finally {
    $store.Close()
  }
}

Ensure-Trusted 'Root'
Ensure-Trusted 'TrustedPublisher'

# ---------------------------------------------------------------- 3. 自检
$script = Get-ChildItem 'Cert:\CurrentUser\My' |
  Where-Object { $_.Thumbprint -eq $cert.Thumbprint -and $_.HasPrivateKey } |
  Select-Object -First 1

Write-Host ''
Write-Host "[cert] 发布者名（UAC 里显示）：$($cert.GetNameInfo('SimpleName', $false))"
Write-Host "[cert] 指纹：$($cert.Thumbprint)"
Write-Host "[cert] 私钥可导出：$([bool]$script.HasPrivateKey)"
Write-Host "[cert] 配置文件：$manifestPath"
Write-Host ''
Write-Host "[cert] 下一步：npm run dist:signed   （打包并自动签名）"
Write-Host "[cert] 给别人装：把 $cer 一起发过去，对方双击导入「受信任的根证书颁发机构」"
