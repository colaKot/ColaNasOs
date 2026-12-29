#!/usr/bin/env node
'use strict';
/**
 * P4-T4 golden 对比：TS photo-ai sidecar ↔ Rust colanas-ai 全管线（`ai-probe analyze --all`）。
 *
 * 判据（计划书 §5.8）：同一样本图片，整份 analyze 结果逐字段对齐：
 *   - faces：数量、score/quality/pose/box/imgWidth/imgHeight，逐张人脸 embedding 余弦 ≥ 0.999；
 *   - scenes / sceneGate：标签顺序、exit/reason/scorable、分数与 margin 容差 2e-3；
 *   - embedding：CLIP 图像 embedding 余弦 ≥ 0.999；
 *   - ocr：文本与行数/坐标完全一致、行分数容差 2e-2；
 *   - activity：标签顺序/键/文案完全一致、分数容差 2e-3。
 * 样本目录：`COLANAS_AI_GOLDEN_DIR` 或 `<repo>/.devdata/golden`（递归收集 jpg/jpeg/png/webp/heic/bmp）。
 * 样本为空 → 打印 SKIP 并 exit 0（本机无真实 golden 样本，门禁不虚报通过）；
 *   `--strict` 时空样本目录直接 exit 2（CI/门禁要求样本就绪）；`--write-manifest` 生成样本列表 manifest.json（sha256/字节数）。
 * 其它可调：`COLANAS_AI_GOLDEN_LIMIT`（只跑前 N 张）、`COLANAS_AI_PROBE`（探针路径）、
 * `COLANAS_AI_GOLDEN_COS_MIN`（默认 0.999）、`COLANAS_AI_GOLDEN_EPS`（分数容差，默认 2e-3）。
 *
 * 注意：门槛要求 ≥200 张真实样本；样本不足 200 张但非空时仍执行对比，并在汇总中标注样本数不足。
 * 运行：`node tool/parity/ai-golden.js`（需要先 `cargo build -p colanas-ai --bin ai-probe`，运行时能加载
 * onnxruntime 1.20 dll —— 默认从 `node_modules/onnxruntime-node/bin/napi-v3/<平台>/<架构>/` 找）。
 */
const fs = require('node:fs');
const path = require('node:path');
const { spawn } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');
const SAMPLE_DIR = process.env.COLANAS_AI_GOLDEN_DIR || path.join(ROOT, '.devdata', 'golden');
const EXTS = new Set(['.jpg', '.jpeg', '.png', '.webp', '.heic', '.bmp']);
const COS_MIN = Number(process.env.COLANAS_AI_GOLDEN_COS_MIN || 0.999);
const EPS = Number(process.env.COLANAS_AI_GOLDEN_EPS || 2e-3);
const OCR_SCORE_EPS = 2e-2;
const GATE_MIN_SAMPLES = 200;
const STRICT = process.argv.includes('--strict');
const WRITE_MANIFEST = process.argv.includes('--write-manifest');
// 并行 worker 数：每个 worker 独立启动一个 photo-ai sidecar，探针用异步 spawn。
// 默认 3（24GB 机器上约 3 个 sidecar + 3 个探针同时跑；内存紧张可设 1 回退串行）。
const CONCURRENCY = Math.max(1, Math.min(8, Number(process.env.COLANAS_AI_GOLDEN_CONCURRENCY || 3) || 3));

function runProbe(probe, src) {
  return new Promise((resolve) => {
    const child = spawn(probe, ['analyze', src, '--all'], {
      windowsHide: true,
      stdio: ['ignore', 'pipe', 'pipe'],
    });
    let out = '';
    let err = '';
    child.stdout.on('data', (c) => {
      out += String(c);
      if (out.length > 96 * 1024 * 1024) child.kill();
    });
    child.stderr.on('data', (c) => { err += String(c); if (err.length > 1024 * 1024) err = err.slice(-512 * 1024); });
    child.on('error', (e) => resolve({ status: -1, stdout: '', stderr: String(e) }));
    child.on('close', (code) => resolve({ status: code === null ? -1 : code, stdout: out, stderr: err }));
  });
}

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
    // TS 侧车作为确定性的 CPU oracle：即使外部为验证 Rust GPU EP 设了 COLANAS_PHOTO_AI_GPU=1，也不让侧车跟着切 GPU
    env: Object.assign({}, process.env, { COLANAS_PHOTO_AI_GPU: '0' }),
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
    try { child.stdin.write(JSON.stringify({ type: 'shutdown', id: 0 }) + '\n'); } catch { /* ignore */ }
    setTimeout(() => { try { child.kill(); } catch { /* ignore */ } }, 50).unref();
  };
  return { invoke, close };
}

function cosine(a, b) {
  let d = 0, na = 0, nb = 0;
  const n = Math.min(a.length, b.length);
  for (let i = 0; i < n; i += 1) { d += a[i] * b[i]; na += a[i] * a[i]; nb += b[i] * b[i]; }
  return d / Math.sqrt(na * nb);
}

function near(a, b, eps) {
  return typeof a === 'number' && typeof b === 'number' && Math.abs(a - b) <= eps;
}

/** 可选数值比较：两侧都缺失（null/undefined）视为一致；否则按 near 容差比较。 */
function nearOpt(a, b, eps) {
  const missA = a === null || a === undefined;
  const missB = b === null || b === undefined;
  if (missA && missB) return true;
  return near(a, b, eps);
}

/** 全管线逐字段对比，返回 { ok, issues[], minCos }。 */
function compareFull(node, rs) {
  const issues = [];
  let minCos = 1;
  const push = (m) => { if (issues.length < 12) issues.push(m); };

  const checkEmb = (label, a, b) => {
    if (!Array.isArray(a) || !Array.isArray(b) || a.length !== b.length) {
      push(`${label}: dim mismatch node=${a && a.length} rust=${b && b.length}`);
      return;
    }
    const cos = cosine(a, b);
    if (cos < minCos) minCos = cos;
    if (!(cos >= COS_MIN)) push(`${label}: cosine ${cos.toFixed(7)} < ${COS_MIN}`);
  };

  // faces
  const nf = Array.isArray(node.faces) ? node.faces : [];
  const rf = Array.isArray(rs.faces) ? rs.faces : [];
  if (nf.length !== rf.length) push(`faces: count node=${nf.length} rust=${rf.length}`);
  for (let i = 0; i < Math.min(nf.length, rf.length); i += 1) {
    const a = nf[i] || {}, b = rf[i] || {};
    if (!near(a.score, b.score, EPS)) push(`faces[${i}].score node=${a.score} rust=${b.score}`);
    if (a.quality !== b.quality) push(`faces[${i}].quality node=${a.quality} rust=${b.quality}`);
    const pa = a.pose || {}, pb = b.pose || {};
    if (!nearOpt(pa.yaw, pb.yaw, 0.05) || !nearOpt(pa.roll, pb.roll, 0.05) || !nearOpt(pa.iod, pb.iod, 1)) {
      push(`faces[${i}].pose node=${JSON.stringify(pa)} rust=${JSON.stringify(pb)}`);
    }
    const ba = a.box || {}, bb = b.box || {};
    if (ba.left !== bb.left || ba.top !== bb.top || ba.width !== bb.width || ba.height !== bb.height) {
      push(`faces[${i}].box node=${JSON.stringify(ba)} rust=${JSON.stringify(bb)}`);
    }
    if (a.imgWidth !== b.imgWidth || a.imgHeight !== b.imgHeight) {
      push(`faces[${i}].imgSize node=${a.imgWidth}x${a.imgHeight} rust=${b.imgWidth}x${b.imgHeight}`);
    }
    checkEmb(`faces[${i}].emb`, a.emb, b.emb);
  }

  // scenes
  const ns = Array.isArray(node.scenes) ? node.scenes : [];
  const rss = Array.isArray(rs.scenes) ? rs.scenes : [];
  if (ns.length !== rss.length) push(`scenes: count node=${ns.length} rust=${rss.length}`);
  for (let i = 0; i < Math.min(ns.length, rss.length); i += 1) {
    const a = ns[i] || {}, b = rss[i] || {};
    if (a.label !== b.label) push(`scenes[${i}].label node=${a.label} rust=${b.label}`);
    if (!near(a.score, b.score, EPS)) push(`scenes[${i}].score node=${a.score} rust=${b.score}`);
  }

  // sceneGate
  const ga = node.sceneGate, gb = rs.sceneGate;
  if ((ga == null) !== (gb == null)) {
    push(`sceneGate: node=${JSON.stringify(ga)} rust=${JSON.stringify(gb)}`);
  } else if (ga != null) {
    if (ga.exit !== gb.exit) push(`sceneGate.exit node=${ga.exit} rust=${gb.exit}`);
    if (ga.reason !== gb.reason) push(`sceneGate.reason node=${ga.reason} rust=${gb.reason}`);
    if (ga.scorable !== gb.scorable) push(`sceneGate.scorable node=${ga.scorable} rust=${gb.scorable}`);
    if (!near(ga.score, gb.score, EPS)) push(`sceneGate.score node=${ga.score} rust=${gb.score}`);
    if (!near(ga.margin, gb.margin, EPS)) push(`sceneGate.margin node=${ga.margin} rust=${gb.margin}`);
  }

  // embedding
  checkEmb('embedding', node.embedding, rs.embedding);

  // ocr
  const oa = node.ocr, ob = rs.ocr;
  if ((oa == null) !== (ob == null)) {
    push(`ocr: node=${oa == null ? 'null' : 'object'} rust=${ob == null ? 'null' : 'object'}`);
  } else if (oa != null) {
    if (oa.text !== ob.text) push(`ocr.text node=${JSON.stringify(String(oa.text || '').slice(0, 40))} rust=${JSON.stringify(String(ob.text || '').slice(0, 40))}`);
    const la = Array.isArray(oa.lines) ? oa.lines : [];
    const lb = Array.isArray(ob.lines) ? ob.lines : [];
    if (la.length !== lb.length) push(`ocr.lines: count node=${la.length} rust=${lb.length}`);
    for (let i = 0; i < Math.min(la.length, lb.length); i += 1) {
      const a = la[i] || {}, b = lb[i] || {};
      if (a.text !== b.text) push(`ocr.lines[${i}].text node=${JSON.stringify(a.text)} rust=${JSON.stringify(b.text)}`);
      if (!near(a.score, b.score, OCR_SCORE_EPS)) push(`ocr.lines[${i}].score node=${a.score} rust=${b.score}`);
      const xa = a.box || {}, xb = b.box || {};
      if (xa.x !== xb.x || xa.y !== xb.y || xa.w !== xb.w || xa.h !== xb.h) {
        push(`ocr.lines[${i}].box node=${JSON.stringify(xa)} rust=${JSON.stringify(xb)}`);
      }
    }
  }

  // activity
  const aa = node.activity, ab = rs.activity;
  if ((aa == null) !== (ab == null)) {
    push(`activity: node=${aa == null ? 'null' : 'object'} rust=${ab == null ? 'null' : 'object'}`);
  } else if (aa != null) {
    if (aa.hasActivity !== ab.hasActivity) push(`activity.hasActivity node=${aa.hasActivity} rust=${ab.hasActivity}`);
    if (!near(aa.topScore, ab.topScore, EPS)) push(`activity.topScore node=${aa.topScore} rust=${ab.topScore}`);
    const ka = Array.isArray(aa.labels) ? aa.labels : [];
    const kb = Array.isArray(ab.labels) ? ab.labels : [];
    if (ka.length !== kb.length) push(`activity.labels: count node=${ka.length} rust=${kb.length}`);
    for (let i = 0; i < Math.min(ka.length, kb.length); i += 1) {
      const a = ka[i] || {}, b = kb[i] || {};
      if (a.key !== b.key || a.label !== b.label) {
        push(`activity.labels[${i}] node=${a.key}/${a.label} rust=${b.key}/${b.label}`);
      }
      if (!near(a.score, b.score, EPS)) push(`activity.labels[${i}].score node=${a.score} rust=${b.score}`);
    }
  }

  return { ok: issues.length === 0, issues, minCos };
}

(async () => {
  let samples = collect(SAMPLE_DIR);
  if (samples.length === 0) {
    if (STRICT) {
      console.error(`[ai-golden] FAIL(--strict): no golden samples under ${SAMPLE_DIR} (gate needs >=200 real samples)`);
      process.exit(2);
    }
    console.log(`[ai-golden] SKIP: no golden samples under ${SAMPLE_DIR} (gate needs >=200 real samples)`);
    return;
  }
  if (WRITE_MANIFEST) {
    const crypto = require('node:crypto');
    const entries = samples.map((p) => {
      const buf = fs.readFileSync(p);
      return { file: path.relative(SAMPLE_DIR, p).replace(/\\/g, '/'), bytes: buf.length, sha256: crypto.createHash('sha256').update(buf).digest('hex') };
    });
    const manifest = { version: 1, createdAt: new Date().toISOString(), count: entries.length, samples: entries };
    const mp = path.join(SAMPLE_DIR, 'manifest.json');
    fs.writeFileSync(mp, JSON.stringify(manifest, null, 2));
    console.log(`[ai-golden] manifest written ${mp} (${entries.length} samples)`);
  }
  const limit = Number(process.env.COLANAS_AI_GOLDEN_LIMIT || 0);
  if (limit > 0) samples = samples.slice(0, limit);
  const probe = findProbe();
  if (!probe) {
    console.error('[ai-golden] FAIL: ai-probe not built (cargo build -p colanas-ai --bin ai-probe)');
    process.exit(1);
  }
  const sidecars = [];
  let passed = 0;
  let minCos = 1;
  const failures = [];
  const workerCount = Math.min(CONCURRENCY, samples.length);
  let cursor = 0;
  const t0 = Date.now();
  const runWorker = async () => {
    const sidecar = startSidecar();
    sidecars.push(sidecar);
    try {
      while (true) {
        const idx = cursor++;
        if (idx >= samples.length) break;
        const src = samples[idx];
        const name = path.relative(SAMPLE_DIR, src) || path.basename(src);
        let nodeRes;
        try {
          nodeRes = await sidecar.invoke('analyze', {
            src, faces: true, scenes: true, embed: true, ocr: true, activity: true,
          });
        } catch (e) {
          failures.push(`${name}: sidecar ${e.message}`);
          continue;
        }
        const p = await runProbe(probe, src);
        if (p.status !== 0) {
          failures.push(`${name}: probe ${String(p.stderr || '').trim().slice(0, 200)}`);
          continue;
        }
        let rsRes;
        try { rsRes = JSON.parse(p.stdout); } catch {
          failures.push(`${name}: probe bad json`);
          continue;
        }
        const cmp = compareFull(nodeRes, rsRes);
        if (cmp.minCos < minCos) minCos = cmp.minCos;
        if (cmp.ok) passed += 1;
        else failures.push(`${name}: ${cmp.issues.join('; ')}`);
      }
    } finally {
      sidecar.close();
    }
  };
  try {
    await Promise.all(Array.from({ length: workerCount }, () => runWorker()));
  } finally {
    for (const s of sidecars) s.close();
  }
  const elapsedSec = ((Date.now() - t0) / 1000).toFixed(1);
  const shortNote = samples.length < GATE_MIN_SAMPLES
    ? ` (WARN: ${samples.length} < ${GATE_MIN_SAMPLES} required real samples; full gate not met yet)`
    : '';
  console.log(`[ai-golden] samples=${samples.length} passed=${passed} minCos=${minCos.toExponential(3)} full=faces+scenes+gate+embedding+ocr+activity concurrency=${workerCount} elapsed=${elapsedSec}s${shortNote}`);
  for (const f of failures.slice(0, 20)) console.log(`[ai-golden] FAIL ${f}`);
  if (failures.length > 0) process.exit(1);
})().catch((e) => { console.error('[ai-golden] error', e); process.exit(1); });