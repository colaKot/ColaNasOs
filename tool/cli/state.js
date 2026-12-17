'use strict';

/**
 * colanas CLI 本地状态：连接配置 + 测试台隔离内核实例登记。
 *
 * 位置：%LOCALAPPDATA%/ColaNasOs/cli/（可用 COLANAS_CLI_HOME 覆盖）
 *   config.json       { baseUrl, token, savedAt }
 *   test-kernels.json { "<pid>": { pid, port, dataDir, baseUrl, startedAt } }
 */

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');

function baseDir() {
  if (process.env.COLANAS_CLI_HOME) return path.resolve(process.env.COLANAS_CLI_HOME);
  const local =
    process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
  return path.join(local, 'ColaNasOs', 'cli');
}

const CONFIG_PATH = () => path.join(baseDir(), 'config.json');
const INSTANCES_PATH = () => path.join(baseDir(), 'test-kernels.json');
const SKILL_MANIFEST_PATH = () => path.join(baseDir(), 'ai-tools.json');

function readJsonFile(file, fallback) {
  try {
    return JSON.parse(fs.readFileSync(file, 'utf8'));
  } catch {
    return fallback;
  }
}

function writeJsonFile(file, data) {
  fs.mkdirSync(path.dirname(file), { recursive: true });
  const tmp = `${file}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(data, null, 2) + '\n', 'utf8');
  fs.renameSync(tmp, file);
}

function readConfig() {
  const c = readJsonFile(CONFIG_PATH(), {}) || {};
  return {
    baseUrl: typeof c.baseUrl === 'string' ? c.baseUrl : '',
    token: typeof c.token === 'string' ? c.token : '',
    savedAt: c.savedAt || null,
  };
}

function writeConfig(cfg) {
  const next = {
    baseUrl: String(cfg.baseUrl || '').replace(/\/+$/, ''),
    token: String(cfg.token || ''),
    savedAt: new Date().toISOString(),
  };
  writeJsonFile(CONFIG_PATH(), next);
  return next;
}

function envFirst(names) {
  for (const n of names) {
    const v = process.env[n];
    if (v && String(v).trim()) return { value: String(v).trim(), name: n };
  }
  return null;
}

/** 连接参数优先级：显式参数 > 环境变量 > 配置文件 > 默认 7788 */
function resolveConnection(opts = {}) {
  const file = readConfig();
  const urlEnv = envFirst(['COLANAS_CLI_URL', 'COLANAS_MCP_BASE_URL']);
  const tokenEnv = envFirst(['COLANAS_CLI_TOKEN', 'COLANAS_MCP_TOKEN']);
  let baseUrl = 'http://127.0.0.1:7788';
  let baseUrlSource = 'default';
  if (file.baseUrl) {
    baseUrl = file.baseUrl;
    baseUrlSource = 'config';
  }
  if (urlEnv) {
    baseUrl = urlEnv.value;
    baseUrlSource = `env:${urlEnv.name}`;
  }
  if (opts.baseUrl) {
    baseUrl = String(opts.baseUrl);
    baseUrlSource = 'arg';
  }
  let token = file.token || '';
  let tokenSource = file.token ? 'config' : 'none';
  if (tokenEnv) {
    token = tokenEnv.value;
    tokenSource = `env:${tokenEnv.name}`;
  }
  if (opts.token) {
    token = String(opts.token);
    tokenSource = 'arg';
  }
  return {
    baseUrl: String(baseUrl).replace(/\/+$/, ''),
    token: String(token || ''),
    baseUrlSource,
    tokenSource,
  };
}

// ---------------------------------------------------------------- 测试台实例

function readInstances() {
  const raw = readJsonFile(INSTANCES_PATH(), {}) || {};
  const out = {};
  for (const [k, v] of Object.entries(raw)) {
    if (!v || typeof v !== 'object') continue;
    const pid = Number(v.pid || k);
    if (!Number.isFinite(pid) || pid <= 0) continue;
    out[String(pid)] = {
      pid,
      port: Number(v.port) || 0,
      dataDir: String(v.dataDir || ''),
      baseUrl: String(v.baseUrl || ''),
      startedAt: v.startedAt || null,
    };
  }
  return out;
}

function writeInstances(map) {
  writeJsonFile(INSTANCES_PATH(), map);
  return map;
}

function addInstance(rec) {
  const map = readInstances();
  map[String(rec.pid)] = {
    pid: Number(rec.pid),
    port: Number(rec.port) || 0,
    dataDir: String(rec.dataDir || ''),
    baseUrl: String(rec.baseUrl || ''),
    startedAt: rec.startedAt || new Date().toISOString(),
  };
  writeInstances(map);
  return map[String(rec.pid)];
}

function pidAlive(pid) {
  if (!Number.isFinite(pid) || pid <= 0) return false;
  try {
    process.kill(pid, 0);
    return true;
  } catch (e) {
    // Windows 下对无权限探测已存在进程会抛 EPERM：仍视为活着
    return Boolean(e && e.code === 'EPERM');
  }
}

function removeInstance(pid) {
  const map = readInstances();
  delete map[String(pid)];
  writeInstances(map);
}

function cleanStaleInstances() {
  const map = readInstances();
  const removed = [];
  for (const [k, inst] of Object.entries(map)) {
    if (!pidAlive(inst.pid)) {
      delete map[k];
      removed.push(inst);
    }
  }
  if (removed.length > 0) writeInstances(map);
  return removed;
}

function readSkillManifest() {
  return readJsonFile(SKILL_MANIFEST_PATH(), null);
}

function writeSkillManifest(data) {
  writeJsonFile(SKILL_MANIFEST_PATH(), data);
  return data;
}

module.exports = {
  baseDir,
  CONFIG_PATH,
  INSTANCES_PATH,
  SKILL_MANIFEST_PATH,
  readConfig,
  writeConfig,
  resolveConnection,
  readInstances,
  writeInstances,
  addInstance,
  removeInstance,
  pidAlive,
  cleanStaleInstances,
  readSkillManifest,
  writeSkillManifest,
};