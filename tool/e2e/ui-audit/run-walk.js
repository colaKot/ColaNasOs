#!/usr/bin/env node
'use strict';
/**
 * 生成巡检配置并拉起 audit-host.js（Electron）。
 * 用法：node run-walk.js --layout singleSidebar --width 1440 --height 900 --out shots-main [--only photo,music]
 */
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { spawnSync } = require('node:child_process');

const REPO = path.resolve(__dirname, '..', '..', '..');
const argv = process.argv.slice(2);
const args = {};
for (let i = 0; i < argv.length; i++) {
  const a = argv[i];
  const m = /^--([^=]+)(?:=(.*))?$/.exec(a);
  if (!m) continue;
  if (m[2] !== undefined) args[m[1]] = m[2];
  else if (i + 1 < argv.length && !argv[i + 1].startsWith('--')) args[m[1]] = argv[++i];
  else args[m[1]] = true;
}
const layout = String(args.layout || 'singleSidebar');
const width = Number(args.width || 1440);
const height = Number(args.height || 900);
const outName = String(args.out || 'shots-main');
const outDir = path.isAbsolute(outName) ? outName : path.join(REPO, 'tool', 'tmp', 'ui-audit-out', outName);
const only = args.only ? String(args.only).split(',') : null;

let settings = {};
try { settings = JSON.parse(fs.readFileSync(path.join(process.env.APPDATA, 'com.colanas/ColaNasOs/settings.json'), 'utf8')); } catch { settings = {}; }
const token = args.token || process.env.COLANAS_AUDIT_TOKEN || settings['auth.token'];
const username = args.username || settings['auth.username'] || 'cola';
const baseUrl = String(args.baseUrl || 'http://127.0.0.1:7788');

const zh = require(path.join(REPO, 'contracts/messages/zh-CN.json')).messages;
const t = (k) => zh[k] || k;
const appContract = require(path.join(REPO, 'contracts/apps.json')).apps;

const APP_CN = { photo: '相册', files: '文件', video: '影视', discover: '发现', music: '音乐', blog: '播客', monitor: '监控', sync: '同步', transmission: '下载', accounts: '用户', terminal: '终端', settings: '设置' };

let apps = [];
for (const id of ['photo', 'files', 'video', 'discover', 'music', 'blog', 'monitor', 'sync', 'transmission', 'terminal', 'settings']) {
  const a = appContract.find((x) => x.id === id);
  const items = [];
  if (a.nav && a.nav.sections) {
    for (const sec of a.nav.sections) {
      for (const it of sec.items || []) {
        if (it.when === 'superAdmin' || it.when === 'mobileApp' || it.when === 'standalone') continue; // 当前账号/端点不显示
        if (it.id === 'lib') continue; // 动态媒体库稍后单独补
        let label = it.labelKey ? t(it.labelKey) : '';
        if (id === 'settings' || id === 'files' || id === 'monitor' || id === 'terminal' || id === 'accounts') continue;
        items.push({ id: it.id, label, when: it.when || '' });
      }
    }
  }
  if (id === 'settings') {
    // 设置页的二级树在 AppShell 里单独构建
    for (const [sid, skey] of [['server', 'settings.nav.server'], ['account', 'settings.nav.account'], ['appearance', 'settings.nav.appearance'], ['logs', 'settings.nav.logs'], ['aiAccess', 'settings.aiAccess.title'], ['other', 'settings.nav.other'], ['about', 'settings.nav.about']]) {
      items.push({ id: sid, label: t(skey) });
    }
  }
  // 单页 App（文件/监控/终端）只测入口
  apps.push({ id, label: APP_CN[id], items, matchHint: { maxHeight: 33 } });
  for (const it of items) it.matchHint = { minHeight: 33 };
}
// blog 的导航键 aiNews 等已由上面取到
if (only) apps = apps.filter((a) => only.includes(a.id));

const cfg = {
  baseUrl,
  token,
  username,
  layout,
  width,
  height,
  outDir,
  mode: 'walk',
  keepNodes: args.keepNodes === 'false' ? false : true,
  apps,
};
const cfgFile = path.join(__dirname, `cfg-${outName}-${Date.now()}.json`);
fs.writeFileSync(cfgFile, JSON.stringify(cfg, null, 1));
const electron = path.join(REPO, 'node_modules/electron/dist/electron.exe');
const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
console.log(`[run-walk] layout=${layout} ${width}x${height} out=${outDir} apps=${apps.map((a) => `${a.label}(${a.items.length})`).join(' ')}`);
const r = spawnSync(electron, [path.join(__dirname, 'audit-host.js'), cfgFile, `--user-data-dir=${path.join(os.tmpdir(), 'colanas-audit-orch-' + Date.now())}`], {
  cwd: REPO,
  env,
  encoding: 'utf8',
  timeout: Number(args.timeoutSec || 900) * 1000,
  maxBuffer: 64 * 1024 * 1024,
  windowsHide: true,
});
const m = /@@([\s\S]*?)@@/.exec(r.stdout || '');
if (m) {
  try {
    const j = JSON.parse(m[1]);
    console.log('[run-walk] host result:', JSON.stringify(j.summary || j.error || j).slice(0, 800));
  } catch (e) {
    console.log('[run-walk] parse fail', m[1].slice(0, 500));
  }
} else {
  console.log('[run-walk] no marker. exit=', r.status, 'stdout tail:', String(r.stdout || '').slice(-800), 'stderr tail:', String(r.stderr || '').slice(-800));
}
try { fs.unlinkSync(cfgFile); } catch {}