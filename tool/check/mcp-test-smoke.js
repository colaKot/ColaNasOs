#!/usr/bin/env node
/**
 * MCP 测试台验收（tool/mcp-test）：
 *   serverInfo / 工具清单 ↔ contracts/mcp-tools.json / 未知工具错误码
 *   起隔离内核 → 建管理员 → 签令牌 → 打接口 → 截图 → 探语义树 → 停实例
 *
 * 不需要 Electron ABI：本脚本自己只是 stdio 客户端，被调用的 MCP 会去 spawn Electron。
 *
 * 用法：node tool/check/mcp-test-smoke.js
 */
'use strict';

const fs = require('node:fs');
const net = require('node:net');
const os = require('node:os');
const path = require('node:path');
const { spawn } = require('node:child_process');

const root = path.join(__dirname, '..', '..');
const manifest = JSON.parse(
  fs.readFileSync(path.join(root, 'contracts', 'mcp-tools.json'), 'utf8'),
);
const expected = (manifest.servers.test.tools || []).map((t) => t.name);

const results = [];
const check = (name, ok, detail) => results.push({ name, ok, detail: detail || '' });
const skip = (name, why) => results.push({ name, ok: true, detail: `SKIP ${why}` });

/** 截图/语义树要有 Web 产物（内核是托管 apps/colanas_os/build/web）：CI 全新 checkout 没有 */
const hasWebBuild = fs.existsSync(
  path.join(root, 'apps', 'colanas_os', 'build', 'web', 'index.html'),
);

function freePort() {
  return new Promise((resolve) => {
    const srv = net.createServer();
    srv.listen(0, '127.0.0.1', () => {
      const p = srv.address().port;
      srv.close(() => resolve(p));
    });
  });
}

/** 起 MCP 子进程（普通 node 即可，它不 require better-sqlite3） */
function startMcp() {
  const child = spawn(process.execPath, [path.join(root, 'tool', 'mcp-test', 'main.js')], {
    cwd: root,
    stdio: ['pipe', 'pipe', 'pipe'],
  });
  let nextId = 1;
  let buf = '';
  let stderrBuf = '';
  const pending = new Map();

  child.stdout.setEncoding('utf8');
  child.stdout.on('data', (chunk) => {
    buf += chunk;
    let idx = buf.indexOf('\n');
    while (idx >= 0) {
      const line = buf.slice(0, idx).trim();
      buf = buf.slice(idx + 1);
      if (line) {
        try {
          const msg = JSON.parse(line);
          const p = pending.get(msg.id);
          if (p) {
            pending.delete(msg.id);
            p(msg);
          }
        } catch {
          /* 忽略非协议行 */
        }
      }
      idx = buf.indexOf('\n');
    }
  });
  child.stderr.on('data', (d) => {
    stderrBuf += String(d);
    if (stderrBuf.length > 4000) stderrBuf = stderrBuf.slice(-4000);
  });

  const call = (method, params, timeoutMs = 90_000) =>
    new Promise((resolve, reject) => {
      const id = nextId++;
      const timer = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`mcp timeout: ${method}\n${stderrBuf.slice(-800)}`));
      }, timeoutMs);
      pending.set(id, (msg) => {
        clearTimeout(timer);
        resolve(msg);
      });
      child.stdin.write(
        JSON.stringify({ jsonrpc: '2.0', id, method, params: params || {} }) + '\n',
      );
    });

  return {
    call,
    /** tools/call 的结果体，isError 时返回 _text */
    tool: async (name, args, timeoutMs) => {
      const msg = await call('tools/call', { name, arguments: args }, timeoutMs);
      if (msg.error) throw new Error(`${name}: ${msg.error.message}`);
      const content = (msg.result && msg.result.content) || [];
      const text = content[0] ? content[0].text : '';
      let parsed;
      try {
        parsed = JSON.parse(text);
      } catch {
        parsed = null;
      }
      return { isError: !!(msg.result && msg.result.isError), parsed, text };
    },
    stderr: () => stderrBuf,
    stop: () => {
      try {
        child.stdin.end();
        child.kill();
      } catch {
        /* 已退出 */
      }
    },
  };
}

(async () => {
  const port = await freePort();
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-mcptest-shots-'));
  const homePng = path.join(outDir, 'home.png');
  const mcp = startMcp();
  let pid = null;

  try {
    // 1. 握手
    const init = await mcp.call('initialize', {}, 20_000);
    check(
      'initialize',
      init.result && init.result.serverInfo && init.result.serverInfo.name === 'colanas-test',
      JSON.stringify(init.result && init.result.serverInfo),
    );

    // 2. 工具清单 ↔ 契约
    const list = await mcp.call('tools/list', {}, 20_000);
    const names = ((list.result && list.result.tools) || []).map((t) => t.name);
    const miss = expected.filter((n) => !names.includes(n));
    const extra = names.filter((n) => !expected.includes(n));
    check(
      'tools_list',
      miss.length === 0 && extra.length === 0,
      `count=${names.length} miss=[${miss}] extra=[${extra}]`,
    );

    // 3. 未知工具 → JSON-RPC 错误码
    const bad = await mcp.call('tools/call', { name: 'nope', arguments: {} }, 20_000);
    check('unknown_tool', bad.error && bad.error.code === -32602, JSON.stringify(bad.error));

    // 4. 起隔离内核
    const boot = await mcp.tool('kernel_boot', { port }, 120_000);
    pid = boot.parsed && boot.parsed.pid;
    check(
      'kernel_boot',
      !boot.isError && boot.parsed && boot.parsed.ok && !!boot.parsed.baseUrl,
      boot.parsed ? `pid=${boot.parsed.pid} ${boot.parsed.baseUrl}` : boot.text.slice(0, 200),
    );
    const baseUrl = boot.parsed && boot.parsed.baseUrl;

    // 5. 建管理员
    const bootUser = await mcp.tool('auth_bootstrap', { baseUrl }, 30_000);
    check(
      'auth_bootstrap',
      !bootUser.isError && bootUser.parsed && bootUser.parsed.ok,
      bootUser.parsed ? JSON.stringify(bootUser.parsed).slice(0, 160) : '',
    );

    // 6. 令牌
    const tok = await mcp.tool('token_issue', { baseUrl, scopes: ['*'] }, 30_000);
    const token = tok.parsed && tok.parsed.token;
    check('token_issue', !tok.isError && !!token, token ? `len=${token.length}` : '');

    // 7. 匿名 401 / 带令牌 200
    const anon = await mcp.tool(
      'api_call',
      { baseUrl, path: '/api/v1/files/list', expectStatus: 401 },
      30_000,
    );
    check(
      'api_call_anonymous_401',
      !anon.isError && anon.parsed && anon.parsed.status === 401,
      anon.parsed ? `status=${anon.parsed.status}` : '',
    );
    const okCall = await mcp.tool(
      'api_call',
      { baseUrl, path: '/api/v1/system/monitor', token, expectStatus: 200 },
      30_000,
    );
    check(
      'api_call_authed_200',
      !okCall.isError && okCall.parsed && okCall.parsed.ok === true,
      okCall.parsed ? `status=${okCall.parsed.status} traceId=${okCall.parsed.traceId}` : '',
    );

    // 8. 截图（带 token 自动登录）
    if (!hasWebBuild) {
      skip('ui_shot', '缺少 apps/colanas_os/build/web（先跑 build-web.bat）');
    } else {
      const shot = await mcp.tool(
        'ui_shot',
        { baseUrl, token, username: 'e2e_admin', out: homePng, settleMs: 2000 },
        120_000,
      );
      const bytes = fs.existsSync(homePng) ? fs.statSync(homePng).size : 0;
      check(
        'ui_shot',
        !shot.isError && shot.parsed && shot.parsed.ok && bytes > 20_000,
        shot.parsed
          ? `bytes=${bytes} ${shot.parsed.width}x${shot.parsed.height}`
          : shot.text.slice(0, 200),
      );
    }

    // 9. 语义树 + 溢出（同时验证「按文案点导航」）
    if (!hasWebBuild) {
      skip('ui_probe', '同上');
      skip('ui_probe_nav', '同上');
    } else {
      const probe = await mcp.tool(
        'ui_probe',
        {
          baseUrl,
          token,
          username: 'e2e_admin',
          nav: ['相册'],
          dismiss: ['知道了'],
          width: 1440,
          height: 900,
        },
        120_000,
      );
      const nodeCount = (probe.parsed && probe.parsed.nodeCount) || 0;
      const clickedOk =
        probe.parsed &&
        Array.isArray(probe.parsed.clicked) &&
        probe.parsed.clicked[0] &&
        probe.parsed.clicked[0].ok;
      check(
        'ui_probe',
        !probe.isError && probe.parsed && probe.parsed.ok && nodeCount > 20 && clickedOk,
        `nodes=${nodeCount} overflow=${((probe.parsed && probe.parsed.overflow) || []).length} diag=${JSON.stringify(
          (probe.parsed && probe.parsed.diag) || null,
        )}`,
      );
      check(
        'ui_probe_nav',
        !!clickedOk,
        JSON.stringify((probe.parsed && probe.parsed.clicked) || []),
      );
    }

    // 10. 报告读取（没跑过 verify 时 exists=false，也算通）
    const rep = await mcp.tool('verify_report', {}, 20_000);
    check(
      'verify_report',
      !rep.isError && rep.parsed && typeof rep.parsed.exists === 'boolean',
      rep.parsed ? `exists=${rep.parsed.exists}` : '',
    );
  } catch (e) {
    check('uncaught', false, String((e && e.message) || e));
  } finally {
    if (pid) {
      try {
        const stop = await mcp.tool('kernel_stop', { pid }, 30_000);
        check(
          'kernel_stop',
          !stop.isError && stop.parsed && stop.parsed.ok === true,
          JSON.stringify(stop.parsed || {}),
        );
      } catch (e) {
        check('kernel_stop', false, String((e && e.message) || e));
      }
    }
    mcp.stop();
  }

  const failed = results.filter((r) => !r.ok);
  for (const r of results) {
    console.log(`[${r.ok ? 'OK' : 'FAIL'}] ${r.name.padEnd(24)} ${r.detail}`);
  }
  console.log(`\n[summary] ${results.length - failed.length}/${results.length} passed`);
  process.exit(failed.length === 0 ? 0 : 1);
})();
