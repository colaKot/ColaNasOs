'use strict';
const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const { spawnSync } = require('node:child_process');
const REPO = path.resolve(__dirname, '..', '..', '..');
const settings = JSON.parse(fs.readFileSync(path.join(process.env.APPDATA, 'com.colanas/ColaNasOs/settings.json'), 'utf8'));
const outDir = path.isAbsolute(process.argv[2] || '') ? process.argv[2] : path.join(REPO, 'tool', 'tmp', 'ui-audit-out', process.argv[2] || 'recapture');
const layout = process.argv[3] || 'singleSidebar';
const pagesArg = process.argv[4];
const pages = JSON.parse(fs.existsSync(pagesArg) ? fs.readFileSync(pagesArg, 'utf8') : pagesArg);
const cfg = {
  baseUrl: process.env.AUDIT_BASE_URL || 'http://127.0.0.1:7788',
  token: process.env.AUDIT_TOKEN || settings['auth.token'],
  username: process.env.AUDIT_USER || 'cola',
  layout,
  width: Number(process.argv[5] || 1440),
  height: Number(process.argv[6] || 900),
  outDir,
  mode: 'pages',
  pages,
};
const cfgFile = path.join(__dirname, 'cfg-recap-' + Date.now() + '.json');
fs.writeFileSync(cfgFile, JSON.stringify(cfg, null, 1));
const env = { ...process.env };
delete env.ELECTRON_RUN_AS_NODE;
const r = spawnSync(path.join(REPO, 'node_modules/electron/dist/electron.exe'), [path.join(__dirname, 'audit-host.js'), cfgFile, '--user-data-dir=' + path.join(os.tmpdir(), 'colanas-audit-recap-' + Date.now())], { cwd: REPO, env, encoding: 'utf8', timeout: 300000, maxBuffer: 64 * 1024 * 1024, windowsHide: true });
const m = /@@([\s\S]*?)@@/.exec(r.stdout || '');
console.log(m ? m[1].slice(0, 600) : 'no marker ' + String(r.stderr || '').slice(-500));
try { fs.unlinkSync(cfgFile); } catch {}