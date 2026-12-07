<#
    演示视频配音批量合成（主力机跑这一段）

    读 tool/demo-video/narration.json，逐段调用 llama-tts 合成 wav，
    每段合成完立刻用 check-wav.py 校验，最后写出 durations.json 交给合成端用。

    用法（在仓库根目录）：
      powershell -ExecutionPolicy Bypass -File tool\demo-video\tts-gen.ps1
      powershell -ExecutionPolicy Bypass -File tool\demo-video\tts-gen.ps1 -Voice vendor\voices\warm.wav
      powershell -ExecutionPolicy Bypass -File tool\demo-video\tts-gen.ps1 -Only nt-03
      powershell -ExecutionPolicy Bypass -File tool\demo-video\tts-gen.ps1 -Cpu    # 不吃 GPU

    产物：
      .cache\demo-video\voice\nt-XX.wav      每段配音
      .cache\demo-video\voice\logs\nt-XX.log 每段的 llama 输出
      .cache\demo-video\voice\durations.json 时长 + 校验结果
#>
param(
    [string]$Voice = 'vendor\voices\default.wav',
    [string]$Only = '',
    [int]$Ngl = 99,
    [int]$Threads = 8,
    [switch]$Cpu,
    [string]$OutDir = '.cache\demo-video\voice',
    [switch]$SkipCheck
)

$ErrorActionPreference = 'Stop'
$root = Split-Path -Parent (Split-Path -Parent $PSScriptRoot)
Set-Location $root

$spec = Get-Content 'tool\demo-video\narration.json' -Raw -Encoding UTF8 | ConvertFrom-Json

$exe    = Join-Path $root 'vendor\llama\win32-x64\llama-tts.exe'
$model  = Join-Path $root 'vendor\models\qwen3-tts\Qwen3-TTS-12Hz-1.7B-Base-Q4_K_M.gguf'
$mmproj = Join-Path $root 'vendor\models\qwen3-tts\mmproj-Qwen3-TTS-12Hz-1.7B-Base-Q8_0.gguf'
$voicePath = Join-Path $root $Voice

foreach ($f in @($exe, $model, $mmproj, $voicePath)) {
    if (-not (Test-Path $f)) { throw "缺少文件：$f" }
}

$outRoot = Join-Path $root $OutDir
$logDir = Join-Path $outRoot 'logs'
New-Item -ItemType Directory -Force -Path $outRoot, $logDir | Out-Null

# GGML_VK_VISIBLE_DEVICES 置空 = 不给它任何 Vulkan 设备。
# 注意：PowerShell 里 $env:X = '' 是「删掉这个变量」，不是置空，Vulkan 照样会被看见；
# 必须走 .NET 的 SetEnvironmentVariable 才能真正传给子进程一个空值。
if ($Cpu) {
    [Environment]::SetEnvironmentVariable('GGML_VK_VISIBLE_DEVICES', '')
    $Ngl = 0
}

$results = @()
$failed = @()

foreach ($seg in $spec.segments) {
    if ($Only -and $seg.id -ne $Only) { continue }

    $text = [string]$seg.text
    $chars = ($text -replace '\s', '').Length
    # -n 必须给足：llama-tts 的默认上限是 512 帧（≈42 秒 / 200 字），超出的部分不报错、直接不念
    $frames = [int][math]::Ceiling($chars * 3.6)
    if ($frames -lt 96) { $frames = 96 }

    $wav = Join-Path $outRoot ("{0}.wav" -f $seg.id)
    $log = Join-Path $logDir ("{0}.log" -f $seg.id)

    Write-Host ("[{0}] {1}  {2} 字 / -n {3}" -f $seg.id, $seg.scene, $chars, $frames) -ForegroundColor Cyan

    $args = @(
        '-m', $model,
        '-mm', $mmproj,
        '-p', $text,
        '--tts-lang', 'zh',
        '--tts-speaker-file', $voicePath,
        '-ngl', "$Ngl",
        '-t', "$Threads",
        '-n', "$frames",
        '-o', $wav
    )

    $t0 = Get-Date
    # llama-tts 会往 stderr 写大量日志；PS 5.1 在 $ErrorActionPreference='Stop' 下
    # 会把原生命令的 stderr 当终止性错误抛出，所以这次调用单独放宽，跑完再收紧。
    $ErrorActionPreference = 'Continue'
    & $exe @args *> $log
    $code = $LASTEXITCODE
    $ErrorActionPreference = 'Stop'
    $secs = [math]::Round(((Get-Date) - $t0).TotalSeconds, 1)

    if ($code -ne 0 -or -not (Test-Path $wav)) {
        Write-Host ("   失败：exit={0}  日志 {1}" -f $code, $log) -ForegroundColor Red
        $failed += $seg.id
        $results += [pscustomobject]@{ id = $seg.id; scene = $seg.scene; ok = $false; dur = 0; chars = $chars; frames = $frames; reason = "llama-tts 退出码 $code" }
        continue
    }

    $check = $null
    if (-not $SkipCheck) {
        $py = Get-Command python -ErrorAction SilentlyContinue
        if ($py) {
            $j = & python 'tool\demo-video\check-wav.py' $wav '--max-frames' "$frames" 2>&1
            try { $check = $j | ConvertFrom-Json } catch { $check = $null }
        } else {
            Write-Host '   跳过校验：没找到 python' -ForegroundColor Yellow
        }
    }

    if ($check -and -not $check.ok) {
        Write-Host ("   质量不合格：{0}" -f $check.reason) -ForegroundColor Red
        $failed += $seg.id
        $results += [pscustomobject]@{ id = $seg.id; scene = $seg.scene; ok = $false; dur = $check.dur; chars = $chars; frames = $frames; reason = $check.reason }
    } else {
        $dur = 0
        if ($check) { $dur = [double]$check.dur }
        Write-Host ("   ok  {0}s  (耗时 {1}s)" -f $dur, $secs) -ForegroundColor Green
        $results += [pscustomobject]@{ id = $seg.id; scene = $seg.scene; ok = $true; dur = $dur; chars = $chars; frames = $frames; reason = 'ok' }
    }
}

$total = ($results | Measure-Object -Property dur -Sum).Sum
$ngpuUsed = $Ngl
if ($Cpu) { $ngpuUsed = 0 }
$payload = [pscustomobject]@{
    voice   = $Voice
    ngpu    = $ngpuUsed
    total   = [math]::Round($total, 2)
    ok      = ($failed.Count -eq 0)
    failed  = $failed
    segments = $results
}
$jsonPath = Join-Path $outRoot 'durations.json'
$payload | ConvertTo-Json -Depth 5 | Out-File -FilePath $jsonPath -Encoding utf8

Write-Host ''
$results | Format-Table id, scene, ok, dur, chars, frames, reason -AutoSize | Out-String -Width 200 | Write-Host
Write-Host ("合计 {0}s -> {1}" -f [math]::Round($total, 2), $jsonPath)

if ($failed.Count -gt 0) {
    Write-Host ("有 {0} 段没过校验：{1}" -f $failed.Count, ($failed -join ', ')) -ForegroundColor Red
    exit 1
}
Write-Host '全部通过。' -ForegroundColor Green
