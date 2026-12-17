'use strict';

/**
 * colanas CLI 核心：命令表 + 共用逻辑。
 * 命令实现来自四组：
 *   - content：原 sidecars/mcp（产品内容）与 photo MCP（相册 HTTP）的 12 个只读工具 → 内核 REST
 *   - dev：原 tool/mcp-dev 工程台 7 个工具
 *   - test：原 tool/mcp-test 测试台 10 个工具
 * 命令行入口见 colanas_cli.js；AI 接入安装见 ai_install.js。
 */

const fs = require('node:fs');
const path = require('node:path');
const state = require('./state');

const CLI_VERSION = '1.0.0';
const ROOT = path.resolve(__dirname, '..', '..');

const content = require('./groups/content');
const dev = require('./groups/dev');
const test = require('./groups/test');

const DEV_CLI_NAMES = {
  doc_search: 'doc-search',
  contract_lookup: 'contract',
  api_endpoint: 'api',
  project_facts: 'facts',
  diag_digest: 'diag-digest',
  diag_static: 'diag-static',
  log_query: 'logs',
};

const TEST_CLI_NAMES = {
  kernel_boot: 'kernel-boot',
  kernel_stop: 'kernel-stop',
  auth_bootstrap: 'auth-bootstrap',
  token_issue: 'token-issue',
  api_call: 'api',
  smoke_run: 'smoke',
  verify_report: 'verify-report',
  log_tail: 'logs',
  ui_shot: 'ui-shot',
  ui_probe: 'ui-probe',
};

const POSITIONAL = {
  'files list': ['path'],
  'photo similar': ['photoId'],
  'dev doc-search': ['q'],
  'dev contract': ['kind'],
  'dev api': ['path'],
  'test api': ['method', 'path'],
  'test smoke': ['script'],
};

function httpGetJson(url, timeoutMs = 5000) {
  const http = require('node:http');
  const https = require('node:https');
  return new Promise((resolve, reject) => {
    let u;
    try {
      u = new URL(url);
    } catch {
      reject(Object.assign(new Error(`URL 不合法：${url}`), { code: 'USAGE' }));
      return;
    }
    const lib = u.protocol === 'https:' ? https : http;
    const req = lib.request(
      u,
      { method: 'GET', timeout: timeoutMs },
      (res) => {
        const chunks = [];
        res.on('data', (c) => chunks.push(c));
        res.on('end', () => {
          const text = Buffer.concat(chunks).toString('utf8');
          let json = null;
          try {
            json = text ? JSON.parse(text) : null;
          } catch {
            /* ignore */
          }
          resolve({ status: res.statusCode, json, text });
        });
      },
    );
    req.on('timeout', () => req.destroy(Object.assign(new Error('request timeout'), { code: 'NOT_CONNECTED' })));
    req.on('error', (e) => reject(Object.assign(new Error(`无法连接 ${u.origin}：${e.message}`), { code: 'NOT_CONNECTED' })));
    req.end();
  });
}

function commandsFromTools(group, tools, cliNameOf) {
  return tools.map((t) => {
    const sub = cliNameOf ? cliNameOf(t) : t.cli;
    const name = group === 'content' ? sub : `${group} ${sub}`;
    return {
      name,
      group,
      legacy: t.legacy || t.name,
      summary: t.description,
      inputSchema: t.inputSchema || { type: 'object', properties: {} },
      positional: POSITIONAL[name] || [],
      content: group === 'content',
      handler: t.handler,
    };
  });
}

function getPackageVersion() {
  try {
    return JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8')).version || null;
  } catch {
    return null;
  }
}

function buildCommands() {
  const list = [];
  list.push(...commandsFromTools('content', content.TOOLS, null));
  list.push(...commandsFromTools('dev', dev.TOOLS, (t) => DEV_CLI_NAMES[t.name] || t.name));
  list.push(...commandsFromTools('test', test.TOOLS, (t) => TEST_CLI_NAMES[t.name] || t.name));

  list.push({
    name: 'version',
    group: 'utility',
    summary: '打印 colanas CLI 版本与运行环境',
    inputSchema: { type: 'object', properties: {} },
    positional: [],
    handler: () => ({
      ok: true,
      name: 'colanas',
      cliVersion: CLI_VERSION,
      version: getPackageVersion(),
      repoRoot: ROOT,
      node: process.version,
      platform: process.platform,
    }),
  });
  list.push({
    name: 'schema',
    group: 'utility',
    summary: '列出全部 CLI 命令、参数与说明（供 AI 自查）',
    inputSchema: { type: 'object', properties: {} },
    positional: [],
    handler: () => {
      const commands = getCommandList().map((c) => ({
        name: c.name,
        group: c.group,
        legacy: c.legacy,
        description: c.summary,
        args: c.positional,
        parameters: c.inputSchema && c.inputSchema.properties ? Object.keys(c.inputSchema.properties) : [],
        required: (c.inputSchema && c.inputSchema.required) || [],
      }));
      return {
        ok: true,
        name: 'colanas',
        cliVersion: CLI_VERSION,
        repoRoot: ROOT,
        count: commands.length,
        commands,
      };
    },
  });
  list.push({
    name: 'connect',
    group: 'utility',
    summary: '保存内核地址与只读令牌（--url / --token）',
    inputSchema: {
      type: 'object',
      properties: {
        url: { type: 'string', description: '内核地址，如 http://127.0.0.1:7788' },
        token: { type: 'string', description: '只读 scoped API 令牌（cnt_...）' },
      },
    },
    positional: [],
    handler: async (ctx) => {
      const args = ctx.rawArgs;
      const cur = state.resolveConnection({});
      const baseUrl = String(args.url || cur.baseUrl || 'http://127.0.0.1:7788').replace(/\/+$/, '');
      const token = String(args.token || cur.token || '');
      if (!token) {
        throw Object.assign(new Error('缺少 --token（在设置 → AI 接入里生成只读令牌）'), { code: 'USAGE' });
      }
      const health = await httpGetJson(`${baseUrl}/health`);
      if (health.status < 200 || health.status >= 300) {
        throw Object.assign(new Error(`内核健康检查失败：HTTP ${health.status}`), { code: 'NOT_CONNECTED' });
      }
      const saved = state.writeConfig({ baseUrl, token });
      return {
        ok: true,
        baseUrl: saved.baseUrl,
        tokenSaved: true,
        configPath: state.CONFIG_PATH(),
        health: health.json || health.text || null,
        hint: '已保存。AI 工具可以直接运行 colanas 命令。',
      };
    },
  });
  list.push({
    name: 'status',
    group: 'utility',
    summary: '查看 CLI 连接状态、内核可达性与测试实例',
    inputSchema: { type: 'object', properties: {} },
    positional: [],
    handler: async (ctx) => {
      const conn = state.resolveConnection(ctx.overrides || {});
      const out = {
        ok: true,
        connected: false,
        baseUrl: conn.baseUrl,
        baseUrlSource: conn.baseUrlSource,
        tokenConfigured: Boolean(conn.token),
        tokenSource: conn.tokenSource,
        configPath: state.CONFIG_PATH(),
        cliVersion: CLI_VERSION,
        repoRoot: ROOT,
        projectVersion: getPackageVersion(),
      };
      try {
        const health = await httpGetJson(`${conn.baseUrl}/health`);
        if (health.status >= 200 && health.status < 300) {
          out.connected = true;
          out.health = health.json || health.text || null;
        } else {
          out.healthStatus = health.status;
        }
      } catch (e) {
        out.error = e.message;
      }
      const removed = state.cleanStaleInstances();
      out.staleTestInstancesRemoved = removed.length;
      out.testInstances = Object.values(state.readInstances()).map((x) => ({
        pid: x.pid,
        port: x.port,
        baseUrl: x.baseUrl,
        dataDir: x.dataDir,
      }));
      return out;
    },
  });
  list.push({
    name: 'doctor',
    group: 'utility',
    summary: '环境自检：仓库、配置、内核连接、令牌、AI 技能安装状态',
    inputSchema: { type: 'object', properties: {} },
    positional: [],
    handler: async (ctx) => {
      const conn = state.resolveConnection(ctx.overrides || {});
      const checks = [];
      const add = (name, ok, detail) => checks.push({ name, ok: Boolean(ok), detail: detail || '' });
      add('node', true, process.version);
      let pkgOk;
      try {
        const pkg = JSON.parse(fs.readFileSync(path.join(ROOT, 'package.json'), 'utf8'));
        pkgOk = pkg.name === 'colanas_os_server';
        add('repo', pkgOk, `${ROOT} (v${pkg.version})`);
      } catch (e) {
        add('repo', false, e.message);
      }
      add('config', Boolean(conn.token), conn.token ? `token from ${conn.tokenSource}` : `未配置令牌：${state.CONFIG_PATH()}`);
      try {
        const health = await httpGetJson(`${conn.baseUrl}/health`);
        add('kernel', health.status === 200, `${conn.baseUrl} → HTTP ${health.status}`);
      } catch (e) {
        add('kernel', false, e.message);
      }
      if (conn.token) {
        try {
          const r = await content.request(conn.baseUrl, conn.token, 'GET', '/api/v1/files/list?path=/&limit=1');
          add('token', true, r ? '只读调用成功' : '只读调用成功');
        } catch (e) {
          add('token', false, e.message);
        }
      } else {
        add('token', false, '未配置令牌');
      }
      try {
        const ai = require('./ai_install');
        const st = ai.status();
        add('ai-skills', st.tools.some((t) => t.state === 'installed'), st.tools.map((t) => `${t.name}:${t.state}`).join(', ') || '未检测到 AI 工具');
        add('launcher', st.launcher.exists && st.launcher.inPath, `${st.launcher.path} (inPath=${st.launcher.inPath})`);
      } catch (e) {
        add('ai-skills', false, e.message);
      }
      const electron = path.join(ROOT, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
      add('electron', fs.existsSync(electron), electron);
      const failed = checks.filter((c) => !c.ok);
      return { ok: failed.length === 0, checks, issues: failed.map((c) => `${c.name}: ${c.detail}`) };
    },
  });
  list.push({
    name: 'install-skill',
    group: 'utility',
    summary: '把 colanas 技能装进检测到的 AI 工具，并生成 colanas.cmd 加入用户 PATH',
    inputSchema: {
      type: 'object',
      properties: {
        status: { type: 'boolean', description: '只查看状态，不安装' },
        all: { type: 'boolean', description: '安装到所有检测到的 AI 工具（默认行为）' },
        tools: { type: 'array', items: { type: 'string' }, description: '只处理指定工具 id（可选）' },
      },
    },
    positional: [],
    handler: async (ctx) => {
      const ai = require('./ai_install');
      const a = ctx.rawArgs;
      if (a.status) return ai.status();
      return ai.install({ tools: a.tools });
    },
  });
  return list;
}

let cachedCommands = null;
function getCommandList() {
  if (!cachedCommands) cachedCommands = buildCommands();
  return cachedCommands;
}

const COMMANDS = new Proxy(
  {},
  {
    get(_t, key) {
      if (typeof key !== 'string') return undefined;
      const hit = getCommandList().find((c) => c.name === key);
      return hit;
    },
    has(_t, key) {
      return getCommandList().some((c) => c.name === key);
    },
    ownKeys() {
      return getCommandList().map((c) => c.name);
    },
    getOwnPropertyDescriptor() {
      return { enumerable: true, configurable: true };
    },
  },
);

module.exports = {
  CLI_VERSION,
  ROOT,
  COMMANDS,
  getCommandList,
  setConnectionProvider: content.setConnectionProvider,
  state,
  content,
};