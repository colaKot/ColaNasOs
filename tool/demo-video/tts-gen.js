#!/usr/bin/env node
/**
 * 演示视频配音批量合成。
 *
 * 读 tool/demo-video/narration.json，逐段调用 llama-tts 合成 wav，每段立刻做质量校验，
 * 最后写 durations.json 交给画面轨使用。无第三方依赖，Node 18+ 即可。
 *
 * 用法：
 *   node tool/demo-video/tts-gen.js                 # 用 GPU（Vulkan）
 *   node tool/demo-video/tts-gen.js --cpu           # 只给 CPU，不给 Vulkan 设备
 *   node tool/demo-video/tts-gen.js --only nt-03    # 只重做一段
 *   node tool/demo-video/tts-gen.js --voice vendor/voices/warm.wav
 *   node tool/demo-video/tts-gen.js --force         # 已存在也重做
 *
 * 为什么环境变量要从这里传：`GGML_VK_VISIBLE_DEVICES=` 必须是**空字符串**才算
 * 「一个 Vulkan 设备都不给」。在 PowerShell 里 `$env:X = ''` 是删掉变量，删掉等于没设，
 * Vulkan 照样被看见；只有直接 spawn 子进程时放一个空值进去才生效。
 */
'use strict';

const { spawn } = require('node:child_process');
const fs = require('node:fs');
const path = require('node:path');

const ROOT = path.resolve(__dirname, '..', '..');
const SPEC = path.join(ROOT, 'tool', 'demo-video', 'narration.json');
const EXE = path.join(ROOT, 'vendor', 'llama', 'win32-x64', 'llama-tts.exe');
const MODEL = path.join(ROOT, 'vendor', 'models', 'qwen3-tts', 'Qwen3-TTS-12Hz-1.7B-Base-Q4_K_M.gguf');
const MMPROJ = path.join(ROOT, 'vendor', 'models', 'qwen3-tts', 'mmproj-Qwen3-TTS-12Hz-1.7B-Base-Q8_0.gguf');

function parseArgs(argv) {
  const o = { voice: 'vendor/voices/default.wav', only: null, ngl: 99, threads: 8, cpu: false, force: false, out: '.cache/demo-video/voice' };
  for (let i = 0; i < argv.length; i += 1) {
    const a = argv[i];
    if (a === '--cpu') o.cpu = true;
    else if (a === '--force') o.force = true;
    else if (a === '--voice') o.voice = argv[++i];
    else if (a === '--only') o.only = argv[++i];
    else if (a === '--ngl') o.ngl = Number(argv[++i]);
    else if (a === '--threads') o.threads = Number(argv[++i]);
    else if (a === '--out') o.out = argv[++i];
    else throw new Error(`未知参数：${a}`);
  }
  if (o.cpu) o.ngl = 0;
  return o;
}

/** -n 必须给足：默认上限 512 帧（≈42 秒），超出部分不报错、直接不念 */
function predictFrames(text) {
  const n = Math.ceil([...text].length * 3.6);
  return Math.max(96, n);
}

/** 读 24kHz/mono/16bit 的 wav，返回质量指标 */
function analyseWav(file) {
  const buf = fs.readFileSync(file);
  if (buf.toString('ascii', 0, 4) !== 'RIFF') throw new Error('不是 wav');
  let off = 12;
  let fmt = null;
  let data = null;
  while (off + 8 <= buf.length) {
    const id = buf.toString('ascii', off, off + 4);
    const len = buf.readUInt32LE(off + 4);
    const body = off + 8;
    if (id === 'fmt ') fmt = { channels: buf.readUInt16LE(body + 2), sr: buf.readUInt32LE(body + 4), bits: buf.readUInt16LE(body + 14) };
    if (id === 'data') data = { start: body, len: Math.min(len, buf.length - body) };
    off += 8 + len + (len % 2);
  }
  if (!fmt || !data) throw new Error('wav 缺少 fmt/data 块');

  const count = Math.floor(data.len / 2);
  const a = new Float32Array(count);
  let dc = 0;
  let sat = 0;
  let sq = 0;
  for (let i = 0; i < count; i += 1) {
    const v = buf.readInt16LE(data.start + i * 2) / 32768;
    a[i] = v;
    dc += v;
    if (Math.abs(v) >= 0.999) sat += 1;
    sq += v * v;
  }
  dc /= Math.max(1, count);
  const rms = Math.sqrt(sq / Math.max(1, count));
  const perCh = count / fmt.channels;
  const dur = perCh / fmt.sr;
  const tailStart = Math.max(0, perCh - Math.floor(fmt.sr * 0.4));
  let tsq = 0;
  for (let i = tailStart; i < perCh; i += 1) tsq += a[i] * a[i];
  const tailRms = Math.sqrt(tsq / Math.max(1, perCh - tailStart));

  return {
    sr: fmt.sr,
    dur: Math.round(dur * 1000) / 1000,
    dc: Math.round(dc * 10000) / 10000,
    satPct: Math.round((sat / Math.max(1, count)) * 100000) / 1000,
    rmsDb: Math.round(20 * Math.log10(Math.max(rms, 1e-9)) * 10) / 10,
    tailRmsDb: Math.round(20 * Math.log10(Math.max(tailRms, 1e-9)) * 10) / 10,
  };
}

function verdict(st, maxFrames) {
  const bad = [];
  if (Math.abs(st.dc) > 0.05) bad.push(`直流偏置 ${st.dc}（后端发散）`);
  if (st.satPct > 1) bad.push(`满幅样本 ${st.satPct}%（应为 0）`);
  if (st.rmsDb < -45) bad.push(`整体音量 ${st.rmsDb} dB（几乎静音）`);
  if (st.tailRmsDb > -20) bad.push(`结尾仍有 ${st.tailRmsDb} dB（没有自然收尾）`);
  const cap = maxFrames / 12;
  if (st.dur >= cap - 0.15) bad.push(`时长 ${st.dur}s 贴着 -n 上限 ${cap.toFixed(2)}s（文本没念完）`);
  return bad;
}

function run(exe, args, env) {
  return new Promise((resolve) => {
    const p = spawn(exe, args, { env, windowsHide: true });
    let err = '';
    p.stderr.on('data', (d) => {
      err += d.toString();
      if (err.length > 400000) err = err.slice(-200000);
    });
    p.stdout.on('data', () => {});
    p.on('error', (e) => resolve({ code: -1, err: String(e) }));
    p.on('close', (code) => resolve({ code, err }));
  });
}

async function main() {
  const opt = parseArgs(process.argv.slice(2));
  for (const f of [SPEC, EXE, MODEL, MMPROJ]) if (!fs.existsSync(f)) throw new Error(`缺少文件：${f}`);

  const spec = JSON.parse(fs.readFileSync(SPEC, 'utf8'));
  const voicePath = path.isAbsolute(opt.voice) ? opt.voice : path.join(ROOT, opt.voice);
  if (!fs.existsSync(voicePath)) throw new Error(`缺少音色：${voicePath}`);

  const outDir = path.join(ROOT, opt.out);
  const logDir = path.join(outDir, 'logs');
  fs.mkdirSync(logDir, { recursive: true });

  const env = { ...process.env };
  if (opt.cpu) env.GGML_VK_VISIBLE_DEVICES = '';
  else delete env.GGML_VK_VISIBLE_DEVICES;

  console.log(`音色 ${path.relative(ROOT, voicePath)} ｜ 设备 ${opt.cpu ? 'CPU（不给 Vulkan）' : `Vulkan -ngl ${opt.ngl}`}`);
  const rows = [];
  const failed = [];

  for (const seg of spec.segments) {
    if (opt.only && seg.id !== opt.only) continue;
    const wav = path.join(outDir, `${seg.id}.wav`);
    const log = path.join(logDir, `${seg.id}.log`);
    const frames = predictFrames(seg.text);
    const chars = [...seg.text.replace(/\s/g, '')].length;

    if (!opt.force && fs.existsSync(wav)) {
      const st = analyseWav(wav);
      const bad = verdict(st, frames);
      rows.push({ id: seg.id, scene: seg.scene, chars, frames, dur: st.dur, ok: bad.length === 0, reason: bad.join('；') || '复用' });
      console.log(`[${seg.id}] ${seg.scene} 复用已有 wav ${st.dur}s`);
      if (bad.length) failed.push(`${seg.id}（${bad.join('；')}）`);
      continue;
    }

    console.log(`[${seg.id}] ${seg.scene} ${chars} 字 / -n ${frames} 合成中…`);
    const t0 = Date.now();
    const r = await run(EXE, [
      '-m', MODEL,
      '-mm', MMPROJ,
      '-p', seg.text,
      '--tts-lang', 'zh',
      '--tts-speaker-file', voicePath,
      '-ngl', String(opt.ngl),
      '-t', String(opt.threads),
      '-n', String(frames),
      '-o', wav,
    ], env);
    fs.writeFileSync(log, r.err, 'utf8');
    const secs = ((Date.now() - t0) / 1000).toFixed(1);

    if (r.code !== 0 || !fs.existsSync(wav)) {
      const tail = r.err.trim().split('\n').slice(-3).join(' | ');
      console.log(`   失败 exit=${r.code} ${tail}`);
      rows.push({ id: seg.id, scene: seg.scene, chars, frames, dur: 0, ok: false, reason: `llama-tts exit ${r.code}` });
      failed.push(`${seg.id}（exit ${r.code}）`);
      continue;
    }

    const st = analyseWav(wav);
    const bad = verdict(st, frames);
    console.log(`   ${bad.length ? '不合格' : 'ok'} ${st.dur}s  DC ${st.dc} 饱和 ${st.satPct}% RMS ${st.rmsDb}dB  (耗时 ${secs}s)`);
    rows.push({ id: seg.id, scene: seg.scene, chars, frames, dur: st.dur, ok: bad.length === 0, reason: bad.join('；') || 'ok' });
    if (bad.length) failed.push(`${seg.id}（${bad.join('；')}）`);
  }

  const total = Math.round(rows.reduce((s, r) => s + r.dur, 0) * 100) / 100;
  const payload = { voice: path.relative(ROOT, voicePath), ngl: opt.ngl, total, ok: failed.length === 0, failed, segments: rows };
  fs.writeFileSync(path.join(outDir, 'durations.json'), JSON.stringify(payload, null, 2), 'utf8');

  console.log('');
  for (const r of rows) console.log(`${r.id.padEnd(6)} ${r.scene.padEnd(10)} ${r.ok ? 'ok ' : 'BAD'} ${String(r.dur).padStart(6)}s  ${r.reason}`);
  console.log(`合计 ${total}s → ${path.relative(ROOT, path.join(outDir, 'durations.json'))}`);

  // 不给 GPU 时的 Vulkan 乱码提示
  if (failed.length && !opt.cpu) {
    console.log('\n有失败：先加 --cpu 重跑一遍，能过说明是 Vulkan 后端的问题（见文档「三个坑」）。');
  }
  process.exit(failed.length ? 1 : 0);
}

main().catch((e) => {
  console.error(e.message || e);
  process.exit(2);
});
