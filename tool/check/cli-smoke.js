#!/usr/bin/env node
/**
 * colanas CLI 验收（替代原 mcp-smoke.js + mcp-test-smoke.js）。
 *
 * 覆盖：
 *   - 未配置 / 不可达时的退出码 3、单行 JSON 输出
 *   - schema（35 条命令 / 29 个原 MCP 工具）
 *   - 隔离内核：kernel-boot → auth-bootstrap → token-issue → connect → 内容 / 相册命令
 *   - dev 工程台命令（doc-search / contract / api / facts / diag-digest / diag-static / logs）
 *   - test 测试台命令（api / logs / smoke / verify-report / ui-shot / ui-probe / kernel-stop）
 *   - test-kernels.json 跨进程登记、停实例后清理
 *   - install-skill --status 与过期技能自动刷新（临时 HOME，不碰真实目录）
 *
 * 用法：node tool/check/cli-smoke.js
 */
'use strict';

const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');
const cli = path.join(root, 'tool', 'cli', 'colanas_cli.js');
const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-cli-smoke-'));
const cliHome = path.join(tmp, 'cli-home');
const kernelDataDir = path.join(tmp, 'kernel-data');

const results = [];
const check = (name, ok, detail = '') => {
  results.push({ name, ok: Boolean(ok), detail: String(detail || '') });
  console.log(`${ok ? '[OK]' : '[FAIL]'} ${name}${detail ? ' — ' + detail : ''}`);
};

function cleanEnv(extra = {}) {
  const env = { ...process.env };
  for (const k of [
    'COLANAS_CLI_URL',
    'COLANAS_CLI_TOKEN',
    'COLANAS_MCP_BASE_URL',
    'COLANAS_MCP_TOKEN',
    'COLANAS_CLI_HOME',
    'ELECTRON_RUN_AS_NODE',
  ]) {
    delete env[k];
  }
  return { ...env, ...extra };
}

function runCli(args, opts = {}) {
  const env = cleanEnv({ COLANAS_CLI_HOME: cliHome, ...(opts.env || {}) });
  const r = spawnSync(process.execPath, [cli, ...args], {
    cwd: root,
    encoding: 'utf8',
    env,
    timeout: opts.timeoutMs || 90000,
    windowsHide: true,
    maxBuffer: 8 * 1024 * 1024,
  });
  const stdout = String(r.stdout || '').trim();
  const lines = stdout ? stdout.split(/\r?\n/).filter(Boolean) : [];
  let json;
  try {
    json = lines.length ? JSON.parse(lines[lines.length - 1]) : null;
  } catch {
    json = null;
  }
  return {
    code: typeof r.status === 'number' ? r.status : r.error ? 1 : 1,
    stdout,
    stderr: String(r.stderr || ''),
    lines,
    json,
    singleLine: lines.length === 1,
    error: r.error ? String(r.error.message || r.error) : '',
  };
}

function freePort() {
  return new Promise((resolve, reject) => {
    const srv = net.createServer();
    srv.on('error', reject);
    srv.listen(0, '127.0.0.1', () => {
      const p = srv.address().port;
      srv.close(() => resolve(p));
    });
  });
}

function health(baseUrl) {
  return runCli(['status', '--base-url', baseUrl]);
}

async function main() {
  const hasWebBuild = fs.existsSync(path.join(root, 'apps', 'colanas_os', 'build', 'web', 'index.html'));
  let port;
  let token;
  let baseUrl;

  try {
    // 1) 未配置 / 不可达 / 用法错误
    {
      const r = runCli(['photo', 'stats']);
      check('未配置令牌：退出码 3 + 单行 JSON', r.code === 3 && r.singleLine && r.json && r.json.code === 'NOT_CONFIGURED', `exit=${r.code} code=${r.json && r.json.code}`);
    }
    {
      const dead = await freePort();
      const r = runCli(['connect', '--url', `http://127.0.0.1:${dead}`, '--token', 'cnt_smoke']);
      check('内核不可达：退出码 3 + NOT_CONNECTED', r.code === 3 && r.singleLine && r.json && r.json.code === 'NOT_CONNECTED', `exit=${r.code} code=${r.json && r.json.code}`);
    }
    {
      const r = runCli(['bogus']);
      check('未知命令：退出码 2 + USAGE', r.code === 2 && r.json && r.json.code === 'USAGE', `exit=${r.code}`);
    }
    {
      const r = runCli(['schema']);
      const cmds = (r.json && r.json.commands) || [];
      check('schema：35 条命令 / 29 个工具命令', r.code === 0 && cmds.length === 35 && cmds.filter((c) => c.legacy).length === 29, `count=${cmds.length}`);
    }
    {
      const r = runCli(['version']);
      check('version 输出单行 JSON', r.code === 0 && r.singleLine && r.json && r.json.ok === true && Boolean(r.json.cliVersion), `v${r.json && r.json.cliVersion}`);
    }

    // 2) 起隔离测试内核
    port = await freePort();
    baseUrl = `http://127.0.0.1:${port}`;
    {
      const r = runCli(['test', 'kernel-boot', '--port', String(port), '--data-dir', kernelDataDir, '--wait-ms', '60000'], { timeoutMs: 100000 });
      const ok = r.code === 0 && r.json && r.json.ok && r.json.port === port && r.json.pid;
      check('test kernel-boot 起隔离内核', ok, `exit=${r.code} ${r.json ? JSON.stringify(r.json).slice(0, 180) : r.stderr.slice(-200)}`);
      const statePath = path.join(cliHome, 'test-kernels.json');
      let saved = {};
      try {
        saved = JSON.parse(fs.readFileSync(statePath, 'utf8'));
      } catch {
        /* ignore */
      }
      check('test-kernels.json 落盘登记', Object.keys(saved).length === 1 && Object.values(saved)[0].port === port, statePath);
    }

    // 3) 登录 / 令牌 / connect
    {
      const r = runCli(['test', 'auth-bootstrap', '--base-url', baseUrl, '--username', 'e2e_admin', '--password', 'E2ePassw0rd!']);
      check('test auth-bootstrap', r.code === 0 && r.json && r.json.ok === true, `exit=${r.code}`);
    }
    {
      const r = runCli(['test', 'token-issue', '--base-url', baseUrl, '--scopes', '*', '--sub', 'e2e']);
      token = (r.json && r.json.token) || '';
      check('test token-issue 签发开发令牌', r.code === 0 && Boolean(token), token ? `len=${token.length}` : `exit=${r.code}`);
    }
    {
      const r = runCli(['connect', '--url', baseUrl, '--token', token]);
      check('colanas connect 保存配置', r.code === 0 && r.json && r.json.ok && r.json.tokenSaved === true, `config=${r.json && r.json.configPath}`);
    }
    {
      const r = runCli(['status']);
      check('status：connected + tokenConfigured', r.code === 0 && r.json && r.json.connected === true && r.json.tokenConfigured === true, `baseUrl=${r.json && r.json.baseUrl}`);
    }

    // 4) 内容 / 相册命令
    const contentCases = [
      ['files', 'list', '/', '--limit', '5'],
      ['photo', 'timeline', '--limit', '5'],
      ['photo', 'recent', '--limit', '5'],
      ['photo', 'search', '--q', 'img', '--limit', '5'],
      ['photo', 'scenes'],
      ['photo', 'faces', '--limit', '5'],
      ['photo', 'stats'],
      ['video', 'list', '--limit', '5'],
      ['music', 'list', '--limit', '5'],
      ['system', 'monitor'],
      ['libraries'],
    ];
    for (const c of contentCases) {
      const r = runCli(c);
      check(`content: colanas ${c.slice(0, 2).join(' ')}`, r.code === 0 && r.singleLine && r.json && r.json.ok === true, `exit=${r.code}${r.json && r.json.ok === false ? ' ' + r.json.code + ' ' + r.json.message : ''}`);
    }
    {
      const r = runCli(['photo', 'similar', 'not-exist-photo-id']);
      check('photo similar 不存在的 id：业务失败退出码 1', r.code === 1 && r.json && r.json.ok === false, `exit=${r.code} code=${r.json && r.json.code}`);
    }

    // 5) dev 工程台
    const devCases = [
      ['dev', 'facts'],
      ['dev', 'doc-search', 'colanas', '--limit', '2'],
      ['dev', 'contract', 'error', '--q', 'notFound'],
      ['dev', 'api', '/api/v1/photo/timeline'],
      ['dev', 'logs', '--limit', '2'],
    ];
    for (const c of devCases) {
      const r = runCli(c);
      check(`dev: colanas ${c.slice(0, 2).join(' ')}`, r.code === 0 && r.singleLine && r.json && r.json.ok === true, `exit=${r.code}${r.json && r.json.ok === false ? ' ' + r.json.message : ''}`);
    }
    {
      const r = runCli(['dev', 'diag-digest']);
      check('dev: colanas dev diag-digest 返回结构化摘要', r.json && typeof r.json.exists === 'boolean' && (r.code === 0 || r.code === 1), `exit=${r.code} exists=${r.json && r.json.exists}`);
    }
    {
      const r = runCli(['dev', 'diag-static', '--checks', 'errors.check', '--timeout-ms', '30000'], { timeoutMs: 60000 });
      check('dev: colanas dev diag-static --checks errors.check', r.code === 0 && r.json && r.json.ok === true, `exit=${r.code}`);
    }

    // 6) test 测试台其他命令
    {
      const r = runCli(['test', 'api', 'GET', '/health', '--base-url', baseUrl, '--expect-status', '200']);
      check('test: api GET /health --expect-status 200', r.code === 0 && r.json && r.json.ok === true, `exit=${r.code}`);
    }
    {
      const r = runCli(['test', 'logs', '--base-url', baseUrl, '--limit', '3']);
      check('test: logs --base-url 读实例日志', r.code === 0 && r.json && r.json.ok === true, `exists=${r.json && r.json.exists} count=${r.json && r.json.count}`);
    }
    {
      const r = runCli(['test', 'smoke', 'version:check', '--timeout-ms', '60000'], { timeoutMs: 70000 });
      check('test: smoke version:check', r.code === 0 && r.json && r.json.ok === true, `exit=${r.code}`);
    }
    {
      const r = runCli(['test', 'verify-report']);
      check('test: verify-report 返回结构化摘要', r.json && typeof r.json.exists === 'boolean' && (r.code === 0 || r.code === 1), `exit=${r.code} exists=${r.json && r.json.exists}`);
    }
    if (hasWebBuild) {
      const out = path.join(tmp, 'smoke-shot.png');
      const r = runCli(
        ['test', 'ui-shot', '--base-url', baseUrl, '--token', token, '--route', '/', '--out', out, '--settle-ms', '1200'],
        { timeoutMs: 90000 },
      );
      check('test: ui-shot 截图返回绝对路径', r.code === 0 && r.json && r.json.ok === true && path.isAbsolute(r.json.out || '') && fs.existsSync(r.json.out), `exit=${r.code} out=${r.json && r.json.out}`);
      const p = runCli(['test', 'ui-probe', '--base-url', baseUrl, '--token', token, '--route', '/', '--settle-ms', '1200'], { timeoutMs: 90000 });
      check('test: ui-probe 返回语义节点', p.code === 0 && p.json && p.json.ok === true && Number.isFinite(p.json.nodeCount), `exit=${p.code} nodes=${p.json && p.json.nodeCount}`);
    } else {
      check('test: ui-shot / ui-probe', true, 'SKIP 无 apps/colanas_os/build/web 产物');
    }

    // 6.5) ai-access 接口（GET status / POST install）：用隔离 HOME 验证一键接入，不碰真实 PATH
    {
      const env2 = {
        USERPROFILE: path.join(tmp, 'fake-home'),
        LOCALAPPDATA: path.join(tmp, 'fake-local'),
        APPDATA: path.join(tmp, 'fake-roaming'),
        COLANAS_CLI_HOME: path.join(tmp, 'cli-home-2'),
        COLANAS_CLI_NO_PATH: '1',
      };
      fs.mkdirSync(path.join(env2.USERPROFILE, 'DoubaoWork', 'skills'), { recursive: true });
      const port2 = await freePort();
      const base2 = `http://127.0.0.1:${port2}`;
      const boot2 = runCli(['test', 'kernel-boot', '--port', String(port2), '--data-dir', path.join(tmp, 'kernel-data-2'), '--wait-ms', '60000'], { env: env2, timeoutMs: 100000 });
      check('ai-access: 隔离内核启动', boot2.code === 0 && boot2.json && boot2.json.ok === true, `exit=${boot2.code}`);
      const tok2r = runCli(['test', 'token-issue', '--base-url', base2, '--scopes', '*', '--sub', 'e2e'], { env: env2 });
      const token2 = (tok2r.json && tok2r.json.token) || '';
      const st = runCli(['test', 'api', 'GET', '/api/v1/ai-access/status', '--base-url', base2, '--token', token2, '--expect-status', '200', '--timeout-ms', '60000'], { env: env2, timeoutMs: 80000 });
      const stJson = st.json && st.json.json;
      check('ai-access: GET /status 返回工具清单与 launcher', st.code === 0 && st.json && st.json.ok === true && stJson && Array.isArray(stJson.tools) && stJson.tools.length >= 1 && stJson.launcher && typeof stJson.launcher.exists === 'boolean', `exit=${st.code} tools=${stJson && stJson.tools && stJson.tools.length}`);
      const body2 = JSON.stringify({ token: 'cnt_smoke_token', baseUrl: base2 });
      const inst = runCli(['test', 'api', 'POST', '/api/v1/ai-access/install', '--base-url', base2, '--token', token2, '--body', body2, '--expect-status', '200'], { env: env2, timeoutMs: 60000 });
      const instJson = inst.json && inst.json.json;
      const skillFile = path.join(env2.USERPROFILE, 'DoubaoWork', 'skills', 'colanas', 'SKILL.md');
      const cfgFile = path.join(env2.COLANAS_CLI_HOME, 'config.json');
      check('ai-access: POST /install 写入技能 + CLI 配置', inst.code === 0 && inst.json && inst.json.ok === true && instJson && instJson.ok === true && Array.isArray(instJson.installed) && instJson.installed.includes('doubao') && fs.existsSync(skillFile) && fs.existsSync(cfgFile) && instJson.tokenConfigured === true, `exit=${inst.code} installed=${instJson && JSON.stringify(instJson.installed)}`);
      const noAuth = runCli(['test', 'api', 'POST', '/api/v1/ai-access/install', '--base-url', base2, '--body', body2, '--expect-status', '401'], { env: env2 });
      check('ai-access: 未带令牌 POST /install 返回 401', noAuth.code === 0 && noAuth.json && noAuth.json.ok === true && noAuth.json.status === 401, `exit=${noAuth.code} status=${noAuth.json && noAuth.json.status}`);
      const limTok = runCli(['test', 'token-issue', '--base-url', base2, '--scopes', 'system:write', '--sub', 'limited'], { env: env2 });
      const limited = runCli(['test', 'api', 'POST', '/api/v1/ai-access/install', '--base-url', base2, '--token', (limTok.json && limTok.json.token) || '', '--body', body2, '--expect-status', '403'], { env: env2 });
      check('ai-access: 非管理员 POST /install 返回 403', limited.code === 0 && limited.json && limited.json.ok === true && limited.json.status === 403, `exit=${limited.code} status=${limited.json && limited.json.status}`);
      runCli(['test', 'kernel-stop', '--port', String(port2)], { env: env2 });
    }

    // 7) 停实例 + 状态清理
    {
      const r = runCli(['test', 'kernel-stop', '--port', String(port)]);
      check('test kernel-stop --port 结束进程树', r.code === 0 && r.json && r.json.ok === true, `exit=${r.code}`);
      let saved = {};
      try {
        saved = JSON.parse(fs.readFileSync(path.join(cliHome, 'test-kernels.json'), 'utf8'));
      } catch {
        /* ignore */
      }
      check('kernel-stop 后实例登记清空', Object.keys(saved).length === 0, JSON.stringify(saved));
      const st = health(baseUrl);
      check('kernel-stop 后内核不可达', st.json && st.json.connected === false, `connected=${st.json && st.json.connected}`);
    }

    // 8) install-skill --status + 自动刷新（临时 HOME）
    {
      const r = runCli(['install-skill', '--status']);
      check('install-skill --status', r.code === 0 && r.json && r.json.ok === true && Array.isArray(r.json.tools), `tools=${r.json && r.json.tools && r.json.tools.length}`);
    }
    {
      const fakeHome = path.join(tmp, 'home');
      const fakeLocal = path.join(tmp, 'local');
      const fakeSkill = path.join(fakeHome, 'fake-ai', 'skills', 'colanas', 'SKILL.md');
      fs.mkdirSync(path.dirname(fakeSkill), { recursive: true });
      fs.writeFileSync(fakeSkill, '<!-- colanas-cli-version: 0.0.1 -->\nold\n', 'utf8');
      const manifestDir = path.join(fakeLocal, 'ColaNasOs', 'cli');
      fs.mkdirSync(manifestDir, { recursive: true });
      fs.writeFileSync(
        path.join(manifestDir, 'ai-tools.json'),
        JSON.stringify({ cliVersion: '0.0.1', installed: [{ id: 'fake-ai', skillPath: fakeSkill }] }),
        'utf8',
      );
      const env = {
        USERPROFILE: fakeHome,
        LOCALAPPDATA: fakeLocal,
        COLANAS_CLI_HOME: path.join(manifestDir, ''),
      };
      const r = runCli(['status'], { env });
      const txt = fs.readFileSync(fakeSkill, 'utf8');
      check('过期技能下次 CLI 调用自动刷新', r.code === 0 && txt.includes('colanas-cli-version: 1.0.0'), `exit=${r.code}`);
    }
  } catch (e) {
    check('cli-smoke 未捕获异常', false, String((e && e.stack) || e));
  } finally {
    try {
      runCli(['test', 'kernel-stop', '--all']);
    } catch {
      /* ignore */
    }
    try {
      fs.rmSync(tmp, { recursive: true, force: true });
    } catch {
      /* ignore */
    }
  }

  const passed = results.filter((r) => r.ok).length;
  const failed = results.filter((r) => !r.ok);
  console.log(`[summary] ${passed}/${results.length} passed${failed.length ? `，失败：${failed.map((f) => f.name).join('；')}` : ''}`);
  process.exit(failed.length ? 1 : 0);
}

main();