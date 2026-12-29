'use strict';
// P0 closure smoke：打包后无 Node 环境下的服务端 + 纯 Rust photo AI + AI 接入 + colanas.exe CLI。
const fs = require('node:fs');
const path = require('node:path');
const { spawn, spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');
const unpacked = path.join(root, 'dist_installer', 'win-unpacked');
const res = path.join(unpacked, 'resources');
const server = path.join(res, 'rust', 'colanas-server_Rust.exe');
const cli = path.join(res, 'cli', 'colanas.exe');
const ffmpeg = path.join(res, 'ffmpeg', 'ffmpeg.exe');
const tmp = path.join(root, '.devdata', 'p0-rust-smoke-' + Date.now());
const dataDir = path.join(tmp, 'data');
const filesRoot = path.join(tmp, 'files');
const home = path.join(tmp, 'home');
const localAppData = path.join(home, 'AppData', 'Local');
const cliHome = path.join(tmp, 'cli-home');
fs.mkdirSync(path.join(filesRoot, 'photos'), { recursive: true });
fs.mkdirSync(home, { recursive: true });
fs.mkdirSync(localAppData, { recursive: true });
const port = 7819;
const base = `http://127.0.0.1:${port}`;
const cleanPath = 'C:\\Windows\\System32;C:\\Windows';
const results = [];
function check(name, ok, detail) {
  results.push({ name, ok: Boolean(ok), detail: String(detail || '') });
  console.log(`${ok ? '[OK]  ' : '[FAIL]'} ${name.padEnd(28)} ${detail || ''}`);
}
const sleep = (ms) => new Promise((r) => setTimeout(r, ms));
async function waitHealth() {
  for (let i = 0; i < 120; i += 1) {
    try {
      const r = await fetch(base + '/health');
      if (r.ok) return true;
    } catch { /* ignore */ }
    await sleep(500);
  }
  return false;
}
function envFor(extra = {}) {
  return {
    ...process.env,
    PATH: cleanPath,
    COLANAS_DATA_DIR: dataDir,
    COLANAS_FILES_ROOT: filesRoot,
    COLANAS_RESOURCES_DIR: res,
    COLANAS_CONTRACTS_DIR: path.join(res, 'contracts'),
    COLANAS_MODEL_DIR: path.join(res, 'models'),
    COLANAS_ORT_DYLIB: path.join(res, 'rust', 'onnxruntime.dll'),
    COLANAS_FFMPEG: ffmpeg,
    COLANAS_DEV_TOKEN: '1',
    COLANAS_JWT_SECRET: 'test-secret-0123456789abcdef',
    COLANAS_LOG_FILE: '0',
    COLANAS_DISABLE_STARTUP_TASK_CHAIN: '1',
    PORT: String(port),
    USERPROFILE: home,
    HOME: home,
    LOCALAPPDATA: localAppData,
    APPDATA: path.join(home, 'AppData', 'Roaming'),
    COLANAS_CLI_HOME: cliHome,
    COLANAS_CLI_NO_PATH: '1',
    ...extra,
  };
}
function runCli(args, env) {
  const r = spawnSync(cli, args, {
    cwd: tmp,
    env,
    encoding: 'utf8',
    timeout: 30000,
    windowsHide: true,
  });
  const out = String(r.stdout || '').trim();
  const lines = out.split(/\r?\n/).filter(Boolean);
  let json = null;
  try {
    json = lines.length ? JSON.parse(lines[lines.length - 1]) : null;
  } catch { /* ignore */ }
  return { status: r.status, stdout: out, stderr: String(r.stderr || ''), lines, json };
}

(async () => {
  check('no_node_in_package', !fs.existsSync(path.join(res, 'node')) && !fs.existsSync(path.join(res, 'tool')), 'resources/node + resources/tool absent');
  const child = spawn(server, ['serve'], { cwd: tmp, env: envFor(), stdio: 'ignore', windowsHide: true });
  try {
    const healthy = await waitHealth();
    check('server_health_no_node_path', healthy, base + '/health');
    if (healthy) {
      // 1) photo AI 真正进程内推理（不设 COLANAS_PHOTO_AI_MOCK）
      const img = path.join(filesRoot, 'photos', 'sky.jpg');
      const g = spawnSync(ffmpeg, ['-hide_banner', '-loglevel', 'error', '-y', '-f', 'lavfi', '-i', 'color=c=skyblue:size=320x240', '-frames:v', '1', img], { env: envFor(), encoding: 'utf8' });
      check('make_test_photo', g.status === 0 && fs.existsSync(img), `exit=${g.status}`);
      const devRes = await fetch(base + '/api/v1/auth/dev-token', { method: 'POST', headers: { 'content-type': 'application/json' }, body: JSON.stringify({ sub: 'admin', scopes: ['*'] }) });
      const devJson = await devRes.json();
      const token = devJson.token;
      check('dev_token', devRes.ok && Boolean(token), devRes.status);
      const auth = { authorization: 'Bearer ' + token, 'content-type': 'application/json' };
      let r = await fetch(base + '/api/v1/photo/libraries', { method: 'POST', headers: auth, body: JSON.stringify({ name: 'photos', path: 'photos' }) });
      check('photo_library_create', r.ok, r.status);
      r = await fetch(base + '/api/v1/photo/scan', { method: 'POST', headers: auth, body: '{}' });
      const scan = await r.json().catch(() => ({}));
      check('photo_scan', r.ok && (scan.images || 0) >= 1, JSON.stringify(scan).slice(0, 160));
      r = await fetch(base + '/api/v1/photo/ai/analyze', { method: 'POST', headers: auth, body: JSON.stringify({ limit: 10 }) });
      const ai = await r.json().catch(() => ({}));
      check('photo_ai_analyze_real_models', r.status === 200 && (ai.processed || 0) >= 1 && (ai.remaining || 0) === 0, `status=${r.status} ${JSON.stringify(ai).slice(0, 180)}`);

      // 2) ai-access 状态/一键接入（纯 Rust）
      r = await fetch(base + '/api/v1/ai-access/status', { headers: auth });
      const st = await r.json().catch(() => ({}));
      check('ai_access_status', r.ok && st.ok === true && /colanas\.exe$/i.test(st.cliScript || '') && st.node === 'rust', `cliScript=${st.cliScript} node=${st.node}`);
      r = await fetch(base + '/api/v1/ai-access/install', { method: 'POST', headers: auth, body: JSON.stringify({ token: 'tok-smoke' }) });
      const inst = await r.json().catch(() => ({}));
      const lp = inst.launcherWritten || '';
      const launcherText = fs.existsSync(lp) ? fs.readFileSync(lp, 'utf8') : '';
      check('ai_access_install', r.ok && inst.ok === true && fs.existsSync(lp) && launcherText.includes('colanas.exe') && !launcherText.includes('node '), `launcher=${lp}`);
      check('ai_access_manifest', fs.existsSync(path.join(cliHome, 'ai-tools.json')) && fs.existsSync(path.join(cliHome, 'config.json')), cliHome);

      // 3) 纯 Rust CLI（PATH 去掉 Node）
      const cliEnv = envFor({ COLANAS_CLI_URL: base, COLANAS_CLI_TOKEN: token });
      let c = runCli(['version'], cliEnv);
      check('cli_version', c.status === 0 && c.lines.length === 1 && c.json && c.json.runtime === 'rust', c.stdout);
      c = runCli(['schema'], cliEnv);
      check('cli_schema', c.status === 0 && c.json && c.json.count === 18 && c.json.commands.some((x) => x.name === 'photo timeline'), `count=${c.json && c.json.count}`);
      c = runCli(['status'], cliEnv);
      check('cli_status_connected', c.status === 0 && c.json && c.json.connected === true && c.json.connected === true, c.stdout.slice(0, 180));
      c = runCli(['connect', '--url', base, '--token', token], cliEnv);
      check('cli_connect', c.status === 0 && c.json && c.json.tokenSaved === true, c.stdout.slice(0, 180));
      const cfgOnlyEnv = envFor({ COLANAS_CLI_URL: '', COLANAS_CLI_TOKEN: '' });
      c = runCli(['photo', 'timeline', '--limit', '5'], cfgOnlyEnv);
      check('cli_photo_timeline', c.status === 0 && c.json && c.json.ok === true && c.json.count >= 1, c.stdout.slice(0, 220));
      c = runCli(['install-skill', '--status'], cliEnv);
      check('cli_install_skill_status', c.status === 0 && c.json && c.json.launcher && c.json.launcher.exists === true, c.stdout.slice(0, 160));
      // launcher 实际可运行
      const l = spawnSync('cmd.exe', ['/d', '/c', lp, 'version'], { cwd: tmp, env: cliEnv, encoding: 'utf8', timeout: 30000, windowsHide: true });
      let lj = null;
      try { lj = JSON.parse(String(l.stdout || '').trim().split(/\r?\n/).filter(Boolean).pop()); } catch { /* ignore */ }
      check('cli_launcher_cmd', l.status === 0 && lj && lj.ok === true && lj.cliVersion === '1.0.0', String(l.stdout || l.stderr || '').slice(0, 160));
    }
  } finally {
    try { spawnSync('taskkill', ['/PID', String(child.pid), '/T', '/F'], { stdio: 'ignore', windowsHide: true }); } catch { /* ignore */ }
  }
  const failed = results.filter((x) => !x.ok);
  console.log(`\n[p0-smoke] ${results.length - failed.length}/${results.length} passed; tmp=${tmp}`);
  process.exit(failed.length ? 1 : 0);
})();