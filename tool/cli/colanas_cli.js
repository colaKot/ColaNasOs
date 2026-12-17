#!/usr/bin/env node
'use strict';

/**
 * colanas CLI 入口。
 *
 * 约定：
 *   - stdout 只输出一行 JSON：成功 {"ok":true,...}，失败 {"ok":false,"code":"...","message":"..."}
 *   - 退出码：0 成功；1 业务/执行失败；2 参数或用法错误；3 未连接内核 / 未配置令牌
 *   - 所有日志都在 stderr（默认静默）；--pretty 仅供人工排查，输出多行缩进 JSON
 *
 * 命令清单：colanas schema
 */

const core = require('./colanas_core');

function usageError(message) {
  return Object.assign(new Error(message), { code: 'USAGE' });
}

function camel(name) {
  return String(name).replace(/-([a-zA-Z0-9])/g, (_, c) => c.toUpperCase());
}

function parseArgv(tokens, cmd) {
  const props = (cmd.inputSchema && cmd.inputSchema.properties) || {};
  const args = {};
  const overrides = {};
  const positional = [];
  const positionalKeys = cmd.positional || [];

  for (let i = 0; i < tokens.length; i += 1) {
    const tok = tokens[i];
    if (!tok.startsWith('--') || tok === '--') {
      positional.push(tok);
      continue;
    }
    let raw = tok.slice(2);
    let hasVal = false;
    let val = undefined;
    const eq = raw.indexOf('=');
    if (eq >= 0) {
      val = raw.slice(eq + 1);
      raw = raw.slice(0, eq);
      hasVal = true;
    }
    const key = camel(raw);
    const schema = props[key];
    if (!schema) {
      if (key === 'baseUrl' || key === 'token') {
        if (!hasVal) {
          if (i + 1 >= tokens.length) throw usageError(`--${raw} 缺少取值`);
          val = tokens[++i];
        }
        overrides[key] = val;
        continue;
      }
      throw usageError(`未知参数 --${raw}（可用：${Object.keys(props).map((k) => '--' + k.replace(/[A-Z]/g, (m) => '-' + m.toLowerCase())).join(' ') || '无'}）`);
    }
    const type = schema.type;
    if (type === 'boolean') {
      if (hasVal) {
        args[key] = val === 'true' || val === '1';
      } else if (tokens[i + 1] === 'true' || tokens[i + 1] === 'false') {
        args[key] = tokens[++i] === 'true';
      } else {
        args[key] = true;
      }
      continue;
    }
    if (!hasVal) {
      if (i + 1 >= tokens.length) throw usageError(`--${raw} 缺少取值`);
      val = tokens[++i];
    }
    if (type === 'array') {
      const arr = String(val)
        .split(',')
        .map((s) => s.trim())
        .filter(Boolean);
      args[key] = Array.isArray(args[key]) ? args[key].concat(arr) : arr;
      continue;
    }
    if (type === 'integer' || type === 'number') {
      const n = Number(val);
      if (!Number.isFinite(n)) throw usageError(`--${raw} 需要数字，收到 ${val}`);
      args[key] = type === 'integer' ? Math.round(n) : n;
      continue;
    }
    if (type === 'object') {
      try {
        args[key] = JSON.parse(String(val));
      } catch {
        throw usageError(`--${raw} 需要合法 JSON`);
      }
      continue;
    }
    args[key] = val;
  }

  for (let i = 0; i < positional.length; i += 1) {
    const key = positionalKeys[i];
    if (!key) {
      throw usageError(`多余的参数：${positional.slice(i).join(' ')}`);
    }
    args[key] = positional[i];
  }
  const required = (cmd.inputSchema && cmd.inputSchema.required) || [];
  for (const key of required) {
    if (args[key] === undefined || args[key] === null || args[key] === '') {
      throw usageError(`缺少必填参数 ${key}`);
    }
  }
  return { args, overrides };
}

function helpPayload() {
  const cmds = core.getCommandList();
  const groups = {};
  for (const c of cmds) {
    if (!groups[c.group]) groups[c.group] = [];
    groups[c.group].push(c.name);
  }
  return {
    ok: true,
    name: 'colanas',
    cliVersion: core.CLI_VERSION,
    usage: 'colanas <命令> [参数...]；完整参数看 colanas schema',
    groups,
    examples: [
      'colanas connect --url http://127.0.0.1:7788 --token cnt_xxx',
      'colanas status',
      'colanas photo search "生日" --limit 20',
      'colanas dev contract error --q notFound',
      'colanas test kernel-boot --port 7901',
      'colanas test ui-shot --base-url http://127.0.0.1:7901 --out shot.png',
      'colanas test kernel-stop --all',
    ],
  };
}

async function main() {
  const argv = process.argv.slice(2);
  let pretty = false;
  const tokens = argv.filter((t) => {
    if (t === '--pretty') {
      pretty = true;
      return false;
    }
    return true;
  });

  const print = (obj, exitCode) => {
    const text = pretty ? JSON.stringify(obj, null, 2) : JSON.stringify(obj);
    process.stdout.write(text + '\n');
    process.exitCode = exitCode;
  };

  try {
    if (tokens.length === 0 || tokens[0] === '--help' || tokens[0] === '-h' || tokens[0] === 'help') {
      print(helpPayload(), 0);
      return;
    }
    const list = core.getCommandList();
    let cmd = list.find((c) => c.name === tokens[0]);
    let rest = tokens.slice(1);
    if (!cmd && tokens.length >= 2) {
      const two = `${tokens[0]} ${tokens[1]}`;
      cmd = list.find((c) => c.name === two);
      if (cmd) rest = tokens.slice(2);
    }
    if (!cmd) {
      // 帮助 AI 自查：给出相近命令
      const guess = list
        .map((c) => c.name)
        .filter((n) => n.startsWith(tokens[0]) || n.includes(tokens[0]))
        .slice(0, 8);
      throw usageError(
        `未知命令：${tokens.slice(0, 2).join(' ')}${guess.length ? `（可能想用：${guess.join(' / ')}）` : ''}；运行 colanas schema 查看全部命令`,
      );
    }
    const { args, overrides } = parseArgv(rest, cmd);
    const ctx = { root: core.ROOT, rawArgs: args, overrides, cliVersion: core.CLI_VERSION };

    if (cmd.content) {
      core.setConnectionProvider(() => {
        const conn = core.state.resolveConnection(overrides);
        if (!conn.token) {
          throw Object.assign(
            new Error('尚未配置只读令牌：运行 colanas connect --url <url> --token <cnt_...>，或在设置 → AI 接入里一键接入'),
            { code: 'NOT_CONFIGURED' },
          );
        }
        return conn;
      });
    }

    // 技能版本升级后的自愈：只在有安装清单时做一次快速检查，不阻塞主流程
    if (cmd.name !== 'install-skill' && cmd.name !== 'schema' && cmd.name !== 'version') {
      try {
        require('./ai_install').refreshStaleQuiet();
      } catch {
        /* 自愈失败不影响命令 */
      }
    }

    const result = cmd.legacy ? await cmd.handler(args) : await cmd.handler(ctx);
    const payload =
      result && typeof result === 'object' && !Array.isArray(result)
        ? { ok: true, ...result }
        : { ok: true, result };
    print(payload, payload.ok === false ? 1 : 0);
  } catch (e) {
    const code = e && e.code ? String(e.code) : 'ERROR';
    const exitCode = code === 'NOT_CONNECTED' || code === 'NOT_CONFIGURED' ? 3 : code === 'USAGE' ? 2 : 1;
    print(
      {
        ok: false,
        code,
        message: String((e && e.message) || e),
        ...(process.env.COLANAS_CLI_DEBUG && e && e.stack ? { stack: e.stack } : {}),
      },
      exitCode,
    );
  }
}

main();