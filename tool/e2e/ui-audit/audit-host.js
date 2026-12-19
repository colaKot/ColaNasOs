#!/usr/bin/env node
/**
 * UI 巡检宿主（Electron 主进程）— 2026-12-18
 * 单窗口连续巡览：点击一级 App / 二级导航，采集语义树、溢出、console、API 耗时、截图与切换耗时。
 * 用法：electron.exe audit-host.js <config.json>
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { app, BrowserWindow, session } = require('electron');

const cfgPath = process.argv[2];
if (!cfgPath || !fs.existsSync(cfgPath)) {
  process.stdout.write('\n@@{"ok":false,"error":"missing config"}@@\n');
  process.exit(2);
}
const cfg = JSON.parse(fs.readFileSync(cfgPath, 'utf8'));
const W = Math.max(320, Number(cfg.width) || 1440);
const H = Math.max(320, Number(cfg.height) || 900);
const BASE = String(cfg.baseUrl || 'http://127.0.0.1:7788').replace(/\/+$/, '');
const LAYOUT = String(cfg.layout || 'singleSidebar');
const OUT = path.resolve(cfg.outDir || path.join(__dirname, 'out'));
fs.mkdirSync(OUT, { recursive: true });
const RESULT_FILE = path.join(OUT, 'result.json');
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

app.commandLine.appendSwitch('force-device-scale-factor', '1');
app.commandLine.appendSwitch('force-renderer-accessibility');
app.on('window-all-closed', () => {});
app.setPath('userData', path.join(require('node:os').tmpdir(), `colanas-audit-${Date.now()}`));

const logs = { console: [], failed: [], net: [] };
const result = {
  startedAt: new Date().toISOString(),
  baseUrl: BASE,
  layout: LAYOUT,
  width: W,
  height: H,
  reloads: [],
  visits: [],
  discovery: {},
};
const flush = () => {
  try {
    fs.writeFileSync(RESULT_FILE, JSON.stringify(result, null, 1));
  } catch {}
};

const done = (payload, code = 0) => {
  process.stdout.write('\n@@' + JSON.stringify(payload) + '@@\n');
  setTimeout(() => app.exit(code), 60);
};
setTimeout(() => done({ ok: false, error: 'audit-host hard timeout' }, 1), Number(cfg.hardTimeoutMs) || 900_000);

const PAGE_HELPERS = `
(() => {
  const clean = (s) => (s || '').replace(/\\s+/g, ' ').trim();
  const all = () => {
    const out = [];
    const roots = [document];
    for (let i = 0; i < roots.length; i++) {
      const r = roots[i];
      let list = [];
      try { list = r.querySelectorAll('*'); } catch (e) {}
      for (const n of list) { out.push(n); if (n.shadowRoot) roots.push(n.shadowRoot); }
    }
    return out;
  };
  const nodes = (limit) => {
    const els = all().filter((n) => n.tagName === 'FLT-SEMANTICS');
    const arr = [];
    for (const n of els) {
      const r = n.getBoundingClientRect();
      const text = clean(n.textContent).slice(0, 200);
      const role = n.getAttribute('role') || '';
      if (!text && !role) continue;
      arr.push({ role, text, x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height),
        label: n.getAttribute('aria-label') || '' });
    }
    return limit ? arr.slice(0, limit) : arr;
  };
  const buttons = () => all()
    .filter((n) => n.tagName === 'FLT-SEMANTICS' && n.getAttribute('role') === 'button')
    .map((n) => { const r = n.getBoundingClientRect(); return { text: clean(n.textContent).slice(0, 80), x: Math.round(r.x), y: Math.round(r.y), w: Math.round(r.width), h: Math.round(r.height) }; });
  const contentSig = (left) => {
    const aw = window.innerWidth, ah = window.innerHeight;
    const ns = nodes();
    const parts = [];
    for (const n of ns) {
      if (n.w <= 0 || n.h <= 0 || !n.text) continue;
      if (n.x < left && n.w <= 200) continue;             // 侧栏
      if (n.w >= aw - 4 && n.h >= ah - 4) continue;        // 根语义节点（含整页文本）
      if (n.w >= aw - 4 && !['heading','button','link'].includes(n.role) && n.y < 80) continue; // 顶栏
      parts.push(n.text);
    }
    return parts.join('|');
  };
  const clickSem = (text, opts) => {
    opts = opts || {};
    const H = window.innerHeight;
    const cands = all().filter((n) => n.tagName === 'FLT-SEMANTICS' && n.getAttribute('role') === 'button')
      .map((n) => ({ n, r: n.getBoundingClientRect(), t: clean(n.textContent) }))
      .filter((o) => o.t === text || (opts.prefix && o.t.startsWith(text)))
      .filter((o) => (opts.xMax == null || o.r.x < opts.xMax) && (opts.xMin == null || o.r.x >= opts.xMin) && (opts.yMin == null || o.r.y >= opts.yMin) && (opts.yMax == null || o.r.y <= opts.yMax))
      .filter((o) => (opts.minHeight == null || o.r.height >= opts.minHeight - 0.5) && (opts.maxHeight == null || o.r.height <= opts.maxHeight + 0.5));
    if (cands.length === 0) return null;
    // 优先点视口内完整可见的那个（同文案多按钮时靠高度/位置区分）
    const vis = cands.filter((o) => o.r.y >= 2 && o.r.y + o.r.height <= H - 2 && o.r.width > 0 && o.r.height > 0);
    const hit = vis[0] || cands[0];
    hit.n.click();
    return { x: Math.round(hit.r.x + hit.r.width / 2), y: Math.round(hit.r.y + hit.r.height / 2), h: Math.round(hit.r.height), w: Math.round(hit.r.width), visible: !!vis[0], matches: cands.length };
  };
  const semCount = () => all().filter((n) => n.tagName === 'FLT-SEMANTICS').length;
  const enableSem = () => {
    if (all().some((n) => n.tagName === 'FLT-SEMANTICS' && n.getAttribute('role') === 'button')) return true;
    const ph = all().find((n) => n.tagName === 'FLT-SEMANTICS-PLACEHOLDER');
    if (ph) { ph.click(); return true; }
    const pane = all().find((n) => n.tagName === 'FLT-GLASS-PANE');
    if (pane) { pane.dispatchEvent(new MouseEvent('click', { bubbles: true })); return true; }
    return false;
  };
  window.__au = { all, nodes, buttons, contentSig, clickSem, semCount, enableSem, resources: () => performance.getEntriesByType('resource').map((e) => ({ name: e.name, start: Math.round(e.startTime), dur: Math.round(e.duration), size: e.transferSize || 0 })) };
  return 1;
})();
`;

app.whenReady().then(async () => {
  const ses = session.defaultSession;
  ses.webRequest.onCompleted((details) => {
    if (!/\/api\//.test(details.url)) return;
    logs.net.push({ t: Date.now(), url: details.url, status: details.statusCode, method: details.method, fromCache: !!details.fromCache });
  });
  ses.webRequest.onErrorOccurred((details) => {
    if (!/\/api\//.test(details.url)) return;
    logs.failed.push({ t: Date.now(), url: details.url, error: details.error, method: details.method });
  });

  const win = new BrowserWindow({
    width: W,
    height: H,
    useContentSize: true,
    show: false,
    paintWhenInitiallyHidden: true,
    webPreferences: { backgroundThrottling: false, contextIsolation: true, nodeIntegration: false },
  });
  const wc = win.webContents;
  const js = (code) => wc.executeJavaScript(code, true);
  wc.on('console-message', (...args) => {
    try {
      const d = args[0];
      if (d && typeof d === 'object' && 'message' in d) {
        logs.console.push({ t: Date.now(), level: d.level, message: String(d.message).slice(0, 1200), source: d.sourceId || '', line: d.lineNumber || 0 });
      } else {
        logs.console.push({ t: Date.now(), level: args[1], message: String(args[2] || '').slice(0, 1200), source: args[4] || '', line: args[3] || 0 });
      }
    } catch {}
  });
  wc.on('did-fail-load', (_e, code, desc, url) => {
    logs.console.push({ t: Date.now(), level: 3, message: `did-fail-load ${code} ${desc} ${url}` });
  });
  wc.on('render-process-gone', (_e, details) => {
    logs.console.push({ t: Date.now(), level: 3, message: `render-process-gone ${JSON.stringify(details)}` });
  });
  wc.on('unresponsive', () => logs.console.push({ t: Date.now(), level: 3, message: 'unresponsive' }));

  const storage = {
    'auth.token': cfg.token,
    'auth.username': cfg.username || 'cola',
    'guide.seen.v1': true,
    'theme.layout': LAYOUT,
  };
  if (cfg.extraStorage) Object.assign(storage, cfg.extraStorage);
  const settingsJson = JSON.stringify(storage);

  const loadAndReady = async (isFirst) => {
    const t0 = Date.now();
    await win.loadURL(BASE + '/');
    await js(PAGE_HELPERS);
    if (isFirst) {
      await js(`localStorage.setItem('colanas.settings', ${JSON.stringify(settingsJson)}); true;`);
      await win.loadURL(BASE + '/');
      await js(PAGE_HELPERS);
    }
    // 等语义树长齐：节点数连续两次一致
    let prev = -1;
    let cnt = 0;
    for (let i = 0; i < 60; i++) {
      await js(`window.__au.enableSem(); 1`);
      cnt = await js(`window.__au.semCount()`);
      if (cnt > 0 && cnt === prev) break;
      prev = cnt;
      await sleep(200);
    }
    return { loadMs: Date.now() - t0, semCount: cnt };
  };

  const state = { consoleIdx: 0, netIdx: 0, resIdx: 0 };
  const resetMarkers = async () => {
    state.consoleIdx = logs.console.length;
    state.netIdx = logs.net.length;
    state.resIdx = await js(`window.__au.resources().length`);
  };
  const collectDelta = async (tStart) => {
    const cons = logs.console.slice(state.consoleIdx);
    const errs = cons.filter((c) => c.level === 3 || c.level === 'error' || /^(Uncaught|Exception|Error:|FlutterError)/.test(c.message));
    const warns = cons.filter((c) => c.level === 2 || c.level === 'warning');
    const net = logs.net.slice(state.netIdx);
    const failed = logs.failed.filter((f) => f.t >= tStart);
    const res = (await js(`window.__au.resources()`)).slice(state.resIdx);
    const api = res
      .filter((r) => /\/api\//.test(r.name))
      .map((r) => ({ path: r.name.replace(BASE, '').split('?')[0], dur: r.dur, size: r.size, start: r.start }))
      .filter((r) => r.start > 0);
    const apiNet = net.map((n) => ({ path: n.url.replace(BASE, '').split('?')[0], status: n.status, method: n.method }));
    return {
      consoleErrors: errs.slice(0, 20),
      consoleWarns: warns.slice(0, 10),
      failedRequests: failed.map((f) => ({ path: f.url.replace(BASE, ''), error: f.error })),
      api,
      apiErrors: apiNet.filter((n) => n.status >= 400 || n.status === 0),
    };
  };

  const scrollSidebar = async (dy) => {
    wc.sendInputEvent({ type: 'mouseWheel', x: 56, y: Math.floor(H / 2), deltaX: 0, deltaY: dy, wheelTicksX: 0, wheelTicksY: Math.sign(dy) * Math.abs(dy) / 100, canScroll: true });
    await sleep(380);
  };

  /** 在侧栏找按钮：找不到就滚。滚完等列表停稳再返回（DOM 语义点击，不依赖坐标） */
  const findSidebarButton = async (label, opts = {}) => {
    const query = async () => js(`(() => {
      const H = window.innerHeight;
      const bs = window.__au.buttons().filter((b) => b.x < 160 && b.w > 0 && b.h > 0);
      const hit = bs.filter((b) => b.text === ${JSON.stringify(label)}
        && (${opts.minHeight == null ? 'true' : `b.h >= ${opts.minHeight - 1}`})
        && (${opts.maxHeight == null ? 'true' : `b.h <= ${opts.maxHeight + 1}`}));
      const vis = hit.find((b) => b.y >= 2 && b.y + b.h <= H - 2);
      return { total: hit.length, visible: vis ? { x: vis.x, y: vis.y, w: vis.w, h: vis.h } : null, any: hit[0] || null };
    })()`);
    // 不先滚到顶：语义节点只要已构建，DOM 点击就能触发（不看坐标）。找不到再滚。
    for (let step = 0; step < 30; step++) {
      const q = await query();
      if (q.total > 0) return { label, minHeight: opts.minHeight, maxHeight: opts.maxHeight };
      await scrollSidebar(-320);
    }
    return null;
  };

  const realClick = async (x, y) => {
    wc.sendInputEvent({ type: 'mouseMove', x, y });
    await sleep(40);
    wc.sendInputEvent({ type: 'mouseDown', x, y, button: 'left', clickCount: 1 });
    await sleep(50);
    wc.sendInputEvent({ type: 'mouseUp', x, y, button: 'left', clickCount: 1 });
  };

  /** 等页面内容稳定：返回首次内容变化与静置耗时 */
  const waitSettled = async (t0, oldSig, opts = {}) => {
    const stableMs = opts.stableMs || 650;
    const timeout = opts.timeout || 12_000;
    const left = opts.left || (LAYOUT === 'singleSidebar' ? 150 : 0);
    let firstChange = null;
    let lastText = oldSig;
    let lastChange = null;
    let stableSince = null;
    let minCount = 0;
    while (Date.now() - t0 < timeout) {
      await sleep(110);
      const snap = await js(`(() => { const s = window.__au.contentSig(${left}); const n = window.__au.nodes(); return { sig: s, count: n.length, hasProgress: n.some(x => /progressbar/i.test(x.role) || /加载中|正在加载|Loading/.test(x.text)) }; })()`);
      if (snap.sig !== lastText) {
        if (firstChange == null) firstChange = Date.now() - t0;
        lastText = snap.sig;
        lastChange = Date.now() - t0;
        stableSince = Date.now();
      } else if (firstChange != null && stableSince == null) {
        stableSince = Date.now();
      }
      if (snap.count > minCount) minCount = snap.count;
      const sinceChange = stableSince == null ? 0 : Date.now() - stableSince;
      if (firstChange != null && sinceChange >= stableMs && Date.now() - t0 >= 500) {
        return { firstContentMs: firstChange, settledMs: Date.now() - t0, timedOut: false, contentLen: snap.sig.length };
      }
    }
    const n = await js(`window.__au.nodes()`);
    return { firstContentMs: firstChange, settledMs: Date.now() - t0, timedOut: firstChange == null || true, contentLen: (lastText || '').length, nodeCount: n.length };
  };

  const capture = async (name) => {
    const t = Date.now();
    // 隐藏窗口的合成帧可能滞后：invalidate 强制重绘后再截，避免截到上一页/加载骨架
    try { wc.invalidate(); } catch {}
    await sleep(380);
    let img = await wc.capturePage();
    await sleep(120);
    try { wc.invalidate(); } catch {}
    await sleep(200);
    img = await wc.capturePage();
    const png = img.toPNG();
    const file = path.join(OUT, name + '.png');
    fs.writeFileSync(file, png);
    // 粗略空白检测：抽样位图颜色
    let distinct = 0;
    try {
      const bmp = img.toBitmap();
      const seen = new Set();
      for (let i = 0; i < bmp.length; i += 4 * 977) { seen.add(bmp.readUInt32LE(i)); if (seen.size > 24) break; }
      distinct = seen.size;
    } catch {}
    return { file, bytes: png.length, capMs: Date.now() - t, distinctColors: distinct };
  };

  const probe = async () => js(`(() => {
    const ns = window.__au.nodes();
    const vw = window.innerWidth, vh = window.innerHeight;
    const overflow = ns.filter((n) => n.w > 2 && n.h > 2 && (n.x + n.w > vw + 1 || n.x < -1)).slice(0, 40);
    const loading = ns.filter((n) => /progressbar/i.test(n.role) || /加载中|正在加载|Loading\\.\\.\\./.test(n.text)).slice(0, 8);
    const tiny = ns.filter((n) => n.text && n.h > 0 && n.h < 12).slice(0, 8);
    return { viewport: { width: vw, height: vh }, count: ns.length, overflow, loading, tiny, nodes: ns };
  })()`);

  const visit = async (meta, action, opts = {}) => {
    await resetMarkers();
    const before = {
      nodes: await js(`window.__au.nodes().length`),
      sig: await js(`window.__au.contentSig(${LAYOUT === 'singleSidebar' ? 150 : 0})`),
    };
    const t0 = Date.now();
    const act = await action();
    if (act && act.ok === false) {
      const rec = { ...meta, ok: false, error: act.error || 'action failed', ...(await collectDelta(t0)) };
      result.visits.push(rec);
      flush();
      return rec;
    }
    const timing = await waitSettled(t0, before.sig, opts);
    if (opts.settleExtra !== 0) await sleep(opts.settleExtra || cfg.settleExtraMs || 700);
    const p = await probe();
    const shot = await capture(meta.shotName);
    const delta = await collectDelta(t0);
    const rec = {
      ...meta,
      ok: true,
      clicked: act,
      ...timing,
      ...delta,
      viewport: p.viewport,
      nodeCount: p.count,
      overflow: p.overflow,
      loading: p.loading,
      tiny: p.tiny,
      shot: { file: shot.file, bytes: shot.bytes, distinctColors: shot.distinctColors },
      nodes: cfg.keepNodes === false ? undefined : p.nodes,
    };
    result.visits.push(rec);
    flush();
    return rec;
  };

  try {
    // ---- 首屏加载
    const first = await loadAndReady(true);
    result.firstLoad = first;
    await sleep(1200); // 等数据请求落定
    if (cfg.mode === 'home') {
      const p = await probe();
      const shot = await capture('home-' + LAYOUT);
      result.visits.push({ app: 'home', ok: true, nodeCount: p.count, overflow: p.overflow, shot });
      flush();
      done({ ok: true, result });
      return;
    }

    const apps = cfg.apps || [];
    let seq = 0;
    if (cfg.mode === 'matrix') {
      // 多种布局 × 各 App 入口页：先在首页点「我的应用」卡片进入，再测一次二级导航（能点到就测）
      const layouts = cfg.layouts || [LAYOUT];
      for (const lay of layouts) {
        // 写 localStorage 换布局并重载
        await js(`(() => { const k='colanas.settings'; const cur=JSON.parse(localStorage.getItem(k)||'{}'); cur['theme.layout']=${JSON.stringify(lay)}; localStorage.setItem(k, JSON.stringify(cur)); return 1; })()`);
        const loaded = await loadAndReady(false);
        result.reloads.push({ app: 'home', layout: lay, ...loaded });
        await sleep(900);
        const hp = await probe();
        const hs = await capture(`home-${lay}`);
        result.visits.push({ app: 'home', layout: lay, ok: true, nodeCount: hp.count, overflow: hp.overflow, loading: hp.loading, shot: { file: hs.file, bytes: hs.bytes }, nodes: hp.nodes });
        flush();
        for (const app of apps) {
          await loadAndReady(false);
          await sleep(650);
          const rec = await visit(
            { app: app.id, appLabel: app.label, itemId: 'entry', itemLabel: app.label, layout: lay, kind: 'matrix', shotName: `m-${lay}-${app.id}` },
            async () => {
              // 首页「我的应用」卡片：优先 x>=160 的内容区按钮
              let c = await js(`window.__au.clickSem(${JSON.stringify(app.label)}, {"xMin":160})`);
              if (!c) c = await js(`window.__au.clickSem(${JSON.stringify(app.label)}, {"xMin":60})`);
              return c ? { ok: true, via: 'sem', ...c } : { ok: false, error: '首页找不到应用入口: ' + app.label };
            },
            { timeout: 6000 },
          );
          // 每个布局/应用只拍 1 个二级页（能点到的话），验证导航机箱切换
          if (rec.ok && app.secondary) {
            const before = await js(`window.__au.nodes().length`);
            const c = await js(`window.__au.clickSem(${JSON.stringify(app.secondary.label)}, {})`);
            if (c) {
              const t0 = Date.now();
              const tm = await waitSettled(t0, await js(`window.__au.contentSig(0)`), { timeout: 8000 });
              await sleep(600);
              const p = await probe();
              const s = await capture(`m-${lay}-${app.id}-${String(app.secondary.id).replace(/[^\w.-]/g, '_')}`);
              result.visits.push({ app: app.id, appLabel: app.label, itemId: app.secondary.id, itemLabel: app.secondary.label, layout: lay, kind: 'matrix-nav', ok: true, ...tm, nodeCount: p.count, overflow: p.overflow, shot: { file: s.file, bytes: s.bytes }, clicked: c });
              flush();
            } else {
              result.visits.push({ app: app.id, layout: lay, itemId: app.secondary.id, itemLabel: app.secondary.label, kind: 'matrix-nav', ok: false, error: '未找到二级入口按钮' });
              flush();
            }
          }
        }
      }
      result.finishedAt = new Date().toISOString();
      flush();
      done({ ok: true, result: { summary: { visits: result.visits.length }, out: OUT } });
      return;
    }
    if (cfg.mode === 'pages') {
      for (const pg of cfg.pages || []) {
        await loadAndReady(false);
        await sleep(pg.waitMs || cfg.afterReloadMs || 900);
        if (pg.home) {
          const p = await probe();
          const s = await capture(pg.shotName || `home-${LAYOUT}-${W}x${H}`);
          result.visits.push({ app: 'home', ok: true, nodeCount: p.count, overflow: p.overflow, loading: p.loading, tiny: p.tiny, shot: { file: s.file, bytes: s.bytes }, nodes: p.nodes });
          flush();
          continue;
        }
        const ab = await findSidebarButton(pg.appLabel, { maxHeight: 33 });
        if (!ab) { result.visits.push({ ...pg, ok: false, error: '找不到 App' }); flush(); continue; }
        await js(`window.__au.clickSem(${JSON.stringify(pg.appLabel)}, {"maxHeight":33})`);
        await sleep(pg.appWaitMs || 1000);
        if (pg.itemLabel) {
          const ib = await findSidebarButton(pg.itemLabel, { minHeight: 33 });
          if (!ib) { const bs = await js(`window.__au.buttons().filter((b) => b.x < 160).map((b) => b.text + '@' + b.y + 'h' + b.h)`); result.visits.push({ ...pg, ok: false, error: '找不到二级项；侧栏按钮=' + bs.join(',').slice(0, 1500) }); flush(); continue; }
          await sleep(150);
          await visit(
            { app: pg.appId, appLabel: pg.appLabel, itemId: pg.itemId, itemLabel: pg.itemLabel, kind: 'recapture', shotName: pg.shotName || `${pg.appId}-${pg.itemId}-recap` },
            async () => {
              const c = await js(`window.__au.clickSem(${JSON.stringify(pg.itemLabel)}, {"minHeight":33})`);
              return c ? { ok: true, via: 'sem', ...c } : { ok: false, error: 'clickSem null' };
            },
            { timeout: pg.waitMs || 15000, stableMs: pg.stableMs || 700, settleExtra: pg.settleExtra == null ? 800 : pg.settleExtra },
          );
        } else {
          const p = await probe();
          const shot = await capture(pg.shotName || `${pg.appId}-entry-recap`);
          result.visits.push({ app: pg.appId, itemId: 'entry', ok: true, nodeCount: p.count, overflow: p.overflow, shot });
          flush();
        }
      }
      result.finishedAt = new Date().toISOString();
      flush();
      done({ ok: true, result: { summary: { visits: result.visits.length }, out: OUT } });
      return;
    }
    for (const app of apps) {
      // 每个 App 前重新加载首页，避免树形侧栏跨 App 滚动与标签歧义
      const reloadT0 = Date.now();
      const loaded = await loadAndReady(false);
      result.reloads.push({ app: app.id, label: app.label, ...loaded, wall: Date.now() - reloadT0 });
      flush();
      await sleep(cfg.afterReloadMs || 900);

      // 若 App 有默认首页（Home）且需要先点 App 行；点击一级 App
      const appBtn = await findSidebarButton(app.label, app.matchHint || {});
      if (!appBtn) {
        result.visits.push({ app: app.id, appLabel: app.label, itemLabel: '(入口)', ok: false, error: `侧栏找不到一级 App：${app.label}` });
        flush();
        continue;
      }
      // 点击 App 行：用真实鼠标
      const appVisit = await visit(
        { app: app.id, appLabel: app.label, itemId: app.items && app.items[0] ? app.items[0].id : 'entry', itemLabel: (app.items && app.items[0] ? app.items[0].label : '(入口)'), kind: 'app-entry', shotName: `${String(seq++).padStart(2, '0')}-${app.id}-entry` },
        async () => {
          const c = await js(`window.__au.clickSem(${JSON.stringify(app.label)}, ${JSON.stringify(app.matchHint || {})})`);
          if (!c) return { ok: false, error: 'clickSem null' };
          return { ok: true, via: 'sem', ...c };
        },
        app.visitOptions || {},
      );
      // 展开后读一下侧栏按钮，记录发现结果
      const sideButtons = await js(`window.__au.buttons().filter((b) => b.x < 160 && b.w > 0 && b.h > 0 && b.y >= 0 && b.y < 1400)`);
      result.discovery[app.id] = sideButtons.map((b) => `${b.text}@${b.y}h${b.h}`);

      // 访问二级项（跳过第一个，已在 entry 点过；若 entry 就是第一项则已覆盖）
      const items = (app.items || []).slice(1);
      for (const it of items) {
        const btn = await findSidebarButton(it.label, it.matchHint || {});
        if (!btn) {
          result.visits.push({ app: app.id, appLabel: app.label, itemId: it.id, itemLabel: it.label, ok: false, error: '侧栏找不到该二级项（可能因权限/无数据隐藏）' });
          flush();
          continue;
        }
        // 真实鼠标点击前先让滚轮停住
        await sleep(150);
        await visit(
          { app: app.id, appLabel: app.label, itemId: it.id, itemLabel: it.label, kind: 'nav', shotName: `${String(seq++).padStart(2, '0')}-${app.id}-${String(it.id).replace(/[^\w.-]/g, '_')}` },
          async () => {
            const c = await js(`window.__au.clickSem(${JSON.stringify(it.label)}, ${JSON.stringify({ minHeight: btn.minHeight, maxHeight: btn.maxHeight })})`);
            if (!c) return { ok: false, error: 'clickSem null' };
            return { ok: true, via: 'sem', ...c };
          },
          it.visitOptions || {},
        );
      }
    }
    // 记录末尾的 console 全量，便于发现遗留错误
    result.allConsoleErrors = logs.console.filter((c) => c.level === 3 || c.level === 'error').slice(0, 100);
    result.finishedAt = new Date().toISOString();
    flush();
    done({ ok: true, result: { summary: { visits: result.visits.length, failed: result.visits.filter((v) => !v.ok).length }, out: OUT } });
  } catch (e) {
    result.error = String((e && e.stack) || e);
    flush();
    done({ ok: false, error: result.error, result });
  }
});