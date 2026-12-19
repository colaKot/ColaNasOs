'use strict';
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { spawnSync } = require('node:child_process');
const REPO = path.resolve(__dirname, '..', '..', '..');
const settings = JSON.parse(fs.readFileSync(path.join(process.env.APPDATA, 'com.colanas/ColaNasOs/settings.json'), 'utf8'));
const argv = process.argv.slice(2);
const args = {};
for (let i = 0; i < argv.length; i++) {
  const m = /^--([^=]+)(?:=(.*))?$/.exec(argv[i]);
  if (!m) continue;
  if (m[2] !== undefined) args[m[1]] = m[2];
  else if (i + 1 < argv.length && !argv[i + 1].startsWith('--')) args[m[1]] = argv[++i];
  else args[m[1]] = true;
}
const layouts = String(args.layouts || 'sideDouble,topBar,sideFlyout,dock').split(',');
const W = Number(args.width || 1440), H = Number(args.height || 900);
const outName = String(args.out || 'matrix');
const outDir = path.isAbsolute(outName) ? outName : path.join(REPO, 'tool', 'tmp', 'ui-audit-out', outName);
const apps = [
  { id: 'photo', label: '相册', secondary: { id: 'timeline', label: '时间轴' } },
  { id: 'files', label: '文件' },
  { id: 'video', label: '影视', secondary: { id: 'collections', label: '我的合集' } },
  { id: 'discover', label: '发现', secondary: { id: 'tasks', label: '任务' } },
  { id: 'music', label: '音乐', secondary: { id: 'songs', label: '歌曲' } },
  { id: 'blog', label: '播客', secondary: { id: 'localBlog', label: '本地博客' } },
  { id: 'monitor', label: '监控' },
  { id: 'sync', label: '同步', secondary: { id: 'transfer', label: '传输记录' } },
  { id: 'transmission', label: '下载', secondary: { id: 'rss', label: 'RSS' } },
  { id: 'terminal', label: '终端' },
  { id: 'settings', label: '设置', secondary: { id: 'appearance', label: '外观' } },
];
const cfg = { baseUrl: 'http://127.0.0.1:7788', token: settings['auth.token'], username: 'cola', layout: layouts[0], width: W, height: H, outDir, mode: 'matrix', layouts, apps, keepNodes: true };
const cfgFile = path.join(__dirname, 'cfg-matrix-' + Date.now() + '.json');
fs.writeFileSync(cfgFile, JSON.stringify(cfg, null, 1));
const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
console.log(`[matrix] layouts=${layouts.join(',')} ${W}x${H}`);
const r = spawnSync(path.join(REPO, 'node_modules/electron/dist/electron.exe'), [path.join(__dirname, 'audit-host.js'), cfgFile, '--user-data-dir=' + path.join(os.tmpdir(), 'colanas-audit-mx-' + Date.now())], { cwd: REPO, env, encoding: 'utf8', timeout: 900000, maxBuffer: 64 * 1024 * 1024, windowsHide: true });
const m = /@@([\s\S]*?)@@/.exec(r.stdout || '');
console.log(m ? m[1].slice(0, 600) : 'no marker ' + String(r.stderr || '').slice(-600));
try { fs.unlinkSync(cfgFile); } catch {}