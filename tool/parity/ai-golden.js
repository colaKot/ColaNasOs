#!/usr/bin/env node
'use strict';
/**
 * P4-T3 golden 对比：TS photo-ai sidecar ↔ Rust colanas-ai（`ai-probe clip`）。
 *
 * 判据（计划书 §5.8）：同一样本图片的 CLIP 图像 embedding 余弦 ≥ 0.999。
 * 样本目录：`COLANAS_AI_GOLDEN_DIR` 或 `<repo>/.devdata/golden`（递归收集 jpg/jpeg/png/webp/heic/bmp）。
 * 样本为空 → 打印 SKIP 并 exit 0（本机无真实 golden 样本，门禁不虚报通过）。
 * 其它可调：`COLANAS_AI_GOLDEN_LIMIT`（只跑前 N 张）、`COLANAS_AI_PROBE`（探针路径）。
 *
 * 运行：`node tool/parity/ai-golden.js`（需要先 `cargo build -p colanas-ai --bin ai-probe`，运行时能加载
 * onnxruntime 1.20 dll —— 默认从 `node_modules/onnxruntime-node/bin/napi-v3/<平台>/<架构>/` 找）。
 */
const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');
const SAMPLE_DIR = process.env.COLANAS_AI_GOLDEN_DIR || path.join(ROOT, '.devdata', 'golden');
const EXTS = new Set(['.jpg', '.jpeg', '.png', '.webp', '.heic', '.bmp']);
const COS_MIN = 0.999;

function collect(dir) {
  const out = [];
  if (!fs.existsSync(dir)) return out;
  const walk = (d) => {
    for (const ent of fs.readdirSync(d, { withFileTypes: true })) {
      const p = path.join(d, ent.name);
      if (ent.isDirectory()) walk(p);
      else if (EXTS.has(path.extname(ent.name).toLowerCase())) out.push(p);
    }
  };
  walk(dir);
  return out.sort();
}

function findProbe() {
  if (process.env.COLANAS_AI_PROBE) return process.env.COLANAS_AI_PROBE;
  for (const prof of ['debug', 'release']) {
    for (const name of ['ai-probe.exe', 'ai-probe']) {
      const p = path.join(ROOT, 'Rust', 'target', prof, name);
      if (fs.existsSync(p)) return p;
    }
  }
  return null;
}

/** photo-ai sidecar NDJSON 客户端（每次 invoke 一条请求，等对应 id 的回包）。 */
function startSidecar() {
  const child = spawn(process.execPath, [path.join(ROOT, 'sidecars', 'photo-ai', 'main.js')], {
    cwd: ROOT,
    stdio: ['pipe', 'pipe', 'pipe'],
    windowsHide: true,
  });
  let buf = '';
  let nextId = 1;
  const pending = new Map();
  child.stderr.on('data', () => {});
  child.stdout.on('data', (c) => {
    buf += String(c);
    let i;
    while ((i = buf.indexOf('\n')) >= 0) {
      const line = buf.slice(0, i).trim();
      buf = buf.slice(i + 1);
      if (!line) continue;
      let msg;
      try { msg = JSON.parse(line); } catch { continue; }
      if (msg.id && pending.has(msg.id)) {
        const { resolve, reject } = pending.get(msg.id);
        pending.delete(msg.id);
        if (msg.ok) resolve(msg.result);
        else reject(new Error(`${msg.error && msg.error.code}: ${msg.error && msg.error.message}`));
      }
    }
  });
  child.on('error', (e) => { for (const p of pending.values()) p.reject(e); pending.clear(); });
  child.on('exit', (code) => {
    for (const p of pending.values()) p.reject(new Error(`sidecar exited (${code})`));
    pending.clear();
  });
  const invoke = (method, params) => new Promise((resolve, reject) => {
    const id = nextId++;
    pending.set(id, { resolve, reject });
    child.stdin.write(JSON.stringify({ type: 'invoke', id, method, params }) + '\n');
  });
  const close = () => {
    try { child.stdin.write(JSON.stringify({ type: 'shutdown', id: 0 }) + '\n'); } catch {}
    setTimeout(() => { try { child.kill(); } catch {} }, 50).unref();
  };
  return { invoke, close };
}

function cosine(a, b) {
  let d = 0, na = 0, nb = 0;
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i += 1) { d += a[i] * b[i]; na += a[i] * a[i]; nb += b[i] * b[i]; }
  return d / Math.sqrt(na * nb);
}

(async () => {
  let samples = collect(SAMPLE_DIR);
  if (samples.length === 0) {
    console.log(`[ai-golden] SKIP: no golden samples under ${SAMPLE_DIR} (gate needs >=200 real samples)`);
    return;
  }
  const limit = Number(process.env.COLANAS_AI_GOLDEN_LIMIT || 0);
  if (limit > 0) samples = samples.slice(0, limit);
  const probe = findProbe();
  if (!probe) {
    console.error('[ai-golden] FAIL: ai-probe not built (cargo build -p colanas-ai --bin ai-probe)');
    process.exit(1);
  }
  const sidecar = startSidecar();
  let passed = 0;
  let minCos = 1;
  const failures = [];
  try {
    for (const src of samples) {
      let nodeEmb;
      try {
        const r = await sidecar.invoke('analyze', { src, faces: false, scenes: false, embed: true });
        nodeEmb = r.embedding;
      } catch (e) {
        failures.push(`${path.basename(src)}: sidecar ${e.message}`);
        continue;
      }
      const p = spawnSync(probe, ['clip', src], { encoding: 'utf8', windowsHide: true });
      if (p.status !== 0) {
        failures.push(`${path.basename(src)}: probe ${String(p.stderr || '').trim().slice(0, 200)}`);
        continue;
      }
      let rsEmb;
      try { rsEmb = JSON.parse(p.stdout).embedding; } catch {
        failures.push(`${path.basename(src)}: probe bad json`);
        continue;
      }
      if (!Array.isArray(nodeEmb) || !Array.isArray(rsEmb) || nodeEmb.length !== rsEmb.length) {
        failures.push(`${path.basename(src)}: dim mismatch node=${nodeEmb && nodeEmb.length} rust=${rsEmb && rsEmb.length}`);
        continue;
      }
      const cos = cosine(nodeEmb, rsEmb);
      if (cos < minCos) minCos = cos;
      if (cos >= COS_MIN) passed += 1;
      else failures.push(`${path.basename(src)}: cosine ${cos.toFixed(7)} < ${COS_MIN}`);
    }
  } finally {
    sidecar.close();
  }
  console.log(`[ai-golden] samples=${samples.length} passed=${passed} minCos=${minCos.toExponential(3)}`);
  for (const f of failures.slice(0, 20)) console.log(`[ai-golden] FAIL ${f}`);
  if (failures.length > 0) process.exit(1);
})().catch((e) => { console.error('[ai-golden] error', e); process.exit(1); });