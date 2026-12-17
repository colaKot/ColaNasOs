#!/usr/bin/env node
/**
 * 测试台截图宿主：**用 Electron 当无头浏览器**跑 Flutter Web 产物，不引入 Playwright。
 *
 *   ELECTRON_RUN_AS_NODE 不能开 —— 这条必须当作真正的 Electron 主进程跑：
 *   node_modules/electron/dist/electron.exe tool/cli/hosts/shot-host.js <config.json>
 *
 * config.json（由 tool/cli/groups/test.js 生成）：
 * {
 *   "url": "http://127.0.0.1:7921/",
 *   "width": 1440, "height": 900,
 *   "out": "D:/tmp/home.png",
 *   "settleMs": 1500,
 *   "full": true,
 *   "storage": { "auth.token": "...", "auth.username": "e2e" },   // 写进 localStorage.colanas.settings
 *   "nav": ["相册", "文件"],                                       // 按可见文案点一级导航
 *   "probe": false                                                  // true 时额外返回语义节点
 * }
 *
 * stdout 只输出一行 JSON 结果；失败时 exitCode=1。
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { app, BrowserWindow } = require('electron');

const cfgPath = process.argv[2];
if (!cfgPath || !fs.existsSync(cfgPath)) {
  process.stdout.write(JSON.stringify({ ok: false, error: 'missing config' }) + '\n');
  process.exit(2);
}
const cfg = JSON.parse(fs.readFileSync(cfgPath, 'utf8'));

const width = Math.max(320, Number(cfg.width) || 1440);
const height = Math.max(320, Number(cfg.height) || 900);
const settleMs = Number(cfg.settleMs) || 3000;
const NAV_TIMEOUT = 8000;

const done = (payload, code = 0) => {
  process.stdout.write(JSON.stringify(payload) + '\n');
  setTimeout(() => app.exit(code), 30);
};

// 45s 兜底：CLI 侧也有超时，但这里早退能省掉僵尸窗口
setTimeout(() => done({ ok: false, error: 'shot-host timeout' }, 1), 45_000);

app.commandLine.appendSwitch('force-device-scale-factor', '1');
// 强制开启渲染器无障碍：Flutter Web 会因此自动建语义树，
// 不用依赖「点一次 Enable accessibility 占位层」这种脆弱路径
app.commandLine.appendSwitch('force-renderer-accessibility');
app.on('window-all-closed', () => {});

// 每次调用用独立 userData，避免多实例抢 Chromium profile 锁
const udArg = process.argv.find((a) => a.startsWith('--user-data-dir='));
if (udArg) {
  const dir = udArg.slice('--user-data-dir='.length);
  fs.mkdirSync(dir, { recursive: true });
  app.setPath('userData', dir);
}

/**
 * 页面里跑的公共片段：开语义树 + 按文案点按钮。
 *
 * Flutter Web 把 `<flt-glass-pane>` 与语义占位放在 **shadow DOM** 里，
 * `document.querySelector` 直接查不到，所以统一用穿透 shadow root 的收集器。
 */
const PAGE_HELPERS = `
  window.__colaAll = (sel) => {
    const out = [];
    const visit = (root) => {
      try { root.querySelectorAll(sel).forEach((n) => out.push(n)); } catch (e) {}
      const kids = root.querySelectorAll ? root.querySelectorAll('*') : [];
      for (const n of kids) if (n.shadowRoot) visit(n.shadowRoot);
    };
    visit(document);
    return out;
  };
  window.__colaEnableSemantics = () => {
    if (window.__colaAll('flt-semantics[role="button"]').length > 0) return true;
    const ph = window.__colaAll('flt-semantics-placeholder')[0];
    if (ph) { ph.click(); return true; }
    const pane = window.__colaAll('flt-glass-pane')[0];
    if (pane) { pane.dispatchEvent(new MouseEvent('click', { bubbles: true })); return true; }
    return false;
  };
  window.__colaClick = (label) => {
    const nodes = window.__colaAll('flt-semantics[role="button"]');
    const hit = nodes.find((n) => (n.textContent || '').trim() === label)
      || nodes.find((n) => (n.textContent || '').trim().startsWith(label));
    if (!hit) return false;
    hit.click();
    return true;
  };
  void 0;
`;

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  const t0 = Date.now();
  await app.whenReady();
  const win = new BrowserWindow({
    width,
    height,
    useContentSize: true,
    show: false,
    paintWhenInitiallyHidden: true,
    webPreferences: {
      backgroundThrottling: false,
      offscreen: false,
      contextIsolation: true,
      nodeIntegration: false,
    },
  });
  const wc = win.webContents;
  const js = (code) => wc.executeJavaScript(code, true);

  await win.loadURL(cfg.url);
  await js(PAGE_HELPERS);

  if (cfg.storage && Object.keys(cfg.storage).length > 0) {
    await js(
      `localStorage.setItem('colanas.settings', ${JSON.stringify(JSON.stringify(cfg.storage))}); true;`,
    );
    await win.loadURL(cfg.url);
    await js(PAGE_HELPERS);
  }
  // 懒加载时看首屏代价用；这两项都是「从进程启动算起」的墙钟毫秒
  const tLoaded = Date.now() - t0;

  // 语义树是异步构建的，且占位层要等 Flutter 首帧之后才可点；
  // 所以每轮都重试一次「点开无障碍」，直到节点出现（DOM click 就够，不需要真实指针）
  let semCount;
  let prev = -1;
  for (let i = 0; i < 24; i += 1) {
    semCount = await js(
      `window.__colaEnableSemantics(); window.__colaAll('flt-semantics').length;`,
    );
    // 节点数连续两轮不变 = 树长齐了，再往下点导航才不会落空
    if (semCount > 0 && semCount === prev) break;
    prev = semCount;
    await sleep(300);
  }

  const diag = await js(`
    (() => ({
      sem: window.__colaAll('flt-semantics').length,
      placeholder: window.__colaAll('flt-semantics-placeholder').length,
      pane: window.__colaAll('flt-glass-pane').length,
      hasHelpers: typeof window.__colaAll === 'function',
    }))();
  `);
  await sleep(300);
  const tFirstSem = Date.now() - t0;

  // 连引擎都没起来，多半是内核没托管到 Web 产物（build-web.bat 没跑过），别截一张误导人的 404
  if (diag.pane === 0 && diag.placeholder === 0 && diag.sem === 0) {
    done({
      ok: false,
      error:
        '页面里没有 Flutter 引擎：确认 apps/colanas_os/build/web 已构建（build-web.bat），或 baseUrl 指向的是内核而不是别的服务',
      diag,
    });
    return;
  }

  // 首启弹窗（如「欢迎使用」）是延迟弹出的：先关、点导航、发现又被挡住就再关一次
  const dismiss = Array.isArray(cfg.dismiss) ? cfg.dismiss : [];
  const closeDialogs = async () => {
    let any = false;
    for (const label of dismiss) {
      const hit = await js(`window.__colaClick(${JSON.stringify(label)})`);
      if (hit) {
        any = true;
        await sleep(600);
      }
    }
    return any;
  };

  const clicked = [];
  for (let round = 0; round < 3; round += 1) {
    await closeDialogs();
    clicked.length = 0;
    for (const label of cfg.nav || []) {
      let ok = false;
      const deadline = Date.now() + NAV_TIMEOUT;
      while (!ok && Date.now() < deadline) {
        ok = await js(`window.__colaClick(${JSON.stringify(label)})`);
        if (!ok) await sleep(250);
      }
      clicked.push({ label, ok });
      if (ok) await sleep(1000);
    }
    // 导航全点到了，但如果弹窗在这之后才冒出来，还得再来一轮把它关掉
    if (!(await closeDialogs())) break;
  }

  await sleep(settleMs);
  // 中文字形来自 fonts_fallback 的按需下载，字库没落地前截出来是方块
  try {
    await js(
      'document.fonts && document.fonts.ready ? document.fonts.ready.then(() => true) : true',
    );
  } catch {
    /* 老引擎没有 FontFaceSet 就跳过 */
  }
  await sleep(300);

  const shot = await wc.capturePage();
  const png = shot.toPNG();
  const out = path.resolve(cfg.out);
  fs.mkdirSync(path.dirname(out), { recursive: true });
  fs.writeFileSync(out, png);

  let probe = null;
  if (cfg.probe) {
    probe = await js(`
      (() => {
        const nodes = window.__colaAll('flt-semantics')
          .map((n) => {
            const r = n.getBoundingClientRect();
            return {
              role: n.getAttribute('role') || '',
              text: (n.textContent || '').trim().slice(0, 120),
              x: Math.round(r.x), y: Math.round(r.y),
              w: Math.round(r.width), h: Math.round(r.height),
            };
          })
          .filter((n) => n.text || n.role);
        const vw = window.innerWidth;
        const overflow = nodes.filter((n) => n.w > 0 && n.x + n.w > vw + 1);
        return {
          viewport: { width: vw, height: window.innerHeight },
          count: nodes.length,
          overflow: overflow.slice(0, 40),
          nodes: nodes.slice(0, 300),
        };
      })();
    `);
  }

  done({
    ok: true,
    out,
    bytes: png.length,
    width: shot.getSize().width,
    height: shot.getSize().height,
    clicked,
    diag,
    probe,
    // 从进程启动算起的墙钟毫秒：load=页面 load 完成，firstSem=Flutter 首帧+无障碍树就绪
    timing: { load: tLoaded, firstPaint: tFirstSem, total: Date.now() - t0 },
  });
})().catch((e) => done({ ok: false, error: String((e && e.stack) || e) }, 1));
