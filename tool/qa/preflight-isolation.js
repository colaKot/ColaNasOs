#!/usr/bin/env node
/**
 * 隔离环境预检：任何 QA / 压测 / 种子脚本在写入前先过这里。
 *
 * 规则（与 docs/功能测试与服务器压力测试计划-2026-12-19.md §1.3 一致）：
 *   - COLANAS_DATA_DIR / COLANAS_FILES_ROOT 必须位于白名单根（默认 D:\colanas-qa，可用 COLANAS_QA_ROOT 覆盖）之内，
 *     且真实路径（解符号链接/junction 后）也在白名单根内；
 *   - 不允许指向生产数据目录 %APPDATA%\colanas_os_server 或其 junction；
 *   - PORT 必须是 1–65535 且不能是生产端口 7788。
 *
 * 用法：
 *   node tool/qa/preflight-isolation.js          # 检查当前环境变量，失败退出码 1
 *   const { assertIsolated, QA_ROOT } = require('./preflight-isolation');
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const QA_ROOT = path.resolve(process.env.COLANAS_QA_ROOT || 'D:\\colanas-qa');
const PROD_DATA_DIR = path.join(process.env.APPDATA || '', 'colanas_os_server');

function norm(p) {
  return path.resolve(p).toLowerCase().replace(/[\\/]+$/, '');
}

function isUnder(child, root) {
  const rel = path.relative(norm(root), norm(child));
  return Boolean(rel) && !rel.startsWith('..') && !path.isAbsolute(rel);
}

/** 实际路径：已存在的部分解 realpath，避免 junction/symlink 把白名单目录指到生产目录 */
function realOf(p) {
  let cur = path.resolve(p);
  const tail = [];
  while (!fs.existsSync(cur)) {
    const parent = path.dirname(cur);
    if (parent === cur) break;
    tail.unshift(path.basename(cur));
    cur = parent;
  }
  try {
    return path.join(fs.realpathSync(cur), ...tail);
  } catch {
    return path.resolve(p);
  }
}

/** 返回错误列表；空数组表示通过 */
function checkIsolated(env = process.env) {
  const errors = [];
  const root = path.resolve(env.COLANAS_QA_ROOT || QA_ROOT);
  const dataDir = String(env.COLANAS_DATA_DIR || '').trim();
  const filesRoot = String(env.COLANAS_FILES_ROOT || '').trim();
  if (!dataDir) errors.push('COLANAS_DATA_DIR 未设置');
  if (!filesRoot) errors.push('COLANAS_FILES_ROOT 未设置');

  for (const [name, value] of [
    ['COLANAS_DATA_DIR', dataDir],
    ['COLANAS_FILES_ROOT', filesRoot],
  ]) {
    if (!value) continue;
    const abs = path.resolve(value);
    if (!isUnder(abs, root)) errors.push(`${name}=${abs} 不在白名单根 ${root} 下`);
    if (PROD_DATA_DIR && (norm(abs) === norm(PROD_DATA_DIR) || isUnder(abs, PROD_DATA_DIR))) {
      errors.push(`${name}=${abs} 指向了生产数据目录`);
    }
    const real = realOf(abs);
    if (!isUnder(real, realOf(root))) errors.push(`${name}=${abs} 的真实路径 ${real} 不在白名单根内`);
    if (PROD_DATA_DIR && (norm(real) === norm(realOf(PROD_DATA_DIR)) || isUnder(real, realOf(PROD_DATA_DIR)))) {
      errors.push(`${name}=${abs} 经符号链接指向了生产数据目录`);
    }
  }

  const portRaw = String(env.PORT || '').trim();
  if (!/^\d+$/.test(portRaw)) {
    errors.push(`PORT=${portRaw || '(空)'} 不是有效端口`);
  } else {
    const port = Number(portRaw);
    if (port < 1 || port > 65535) errors.push(`PORT=${port} 超出范围`);
    if (port === 7788) errors.push('PORT 不能使用生产端口 7788');
  }
  return { ok: errors.length === 0, errors, root, dataDir, filesRoot };
}

function assertIsolated(env = process.env) {
  const r = checkIsolated(env);
  if (!r.ok) throw new Error('隔离预检失败：\n - ' + r.errors.join('\n - '));
  return r;
}

module.exports = { QA_ROOT, PROD_DATA_DIR, checkIsolated, assertIsolated, isUnder, realOf };

if (require.main === module) {
  const r = checkIsolated(process.env);
  if (!r.ok) {
    console.error('[QA] 隔离预检失败：\n - ' + r.errors.join('\n - '));
    process.exit(1);
  }
  console.log('[QA] 隔离预检通过', JSON.stringify({ root: r.root, dataDir: r.dataDir, filesRoot: r.filesRoot, port: process.env.PORT }));
}