#!/usr/bin/env node
/**
 * `tr('key', {...})` 的实参与契约占位符对账。
 *
 * 为什么要有：`tr()` 只把「传进来的实参」做 `{name}` 替换，**多传的实参被静默丢弃**，
 * 少传的占位符则原样留在界面上。
 * 2026-12-18 实测发现 `video.dup.btime` 文案是「创建时间」而调用传了 `{date}`，
 * 于是查重页每张卡片都只有「创建时间」四个字、没有日期；门禁全绿。
 *
 * 检查三类问题：
 *   1. 有实参、文案没占位符  → 值被丢弃（错误，会丢信息）
 *   2. 传了 map、文案缺对应占位符 → 显示 `{xxx}`（错误）
 *   3. 文案有占位符、调用完全没传 map → 显示 `{xxx}`（警告，可能是别的分支传了）
 *
 * 用法：node tool/check/i18n-placeholders.js [--json]
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.join(__dirname, '..', '..');
const registry = JSON.parse(
  fs.readFileSync(path.join(root, 'contracts', 'i18n.json'), 'utf-8'),
).keys;
/** key → Set<placeholder> */
const declared = new Map();
for (const [key, spec] of Object.entries(registry)) {
  declared.set(key, new Set(spec && typeof spec === 'object' ? Object.keys(spec) : []));
}

const SCAN_DIRS = [
  'apps/colanas_os/lib',
  ...fs
    .readdirSync(path.join(root, 'packages'), { withFileTypes: true })
    .filter((e) => e.isDirectory())
    .map((e) => `packages/${e.name}/lib`),
];

const KEY_RE = /^[a-z][a-zA-Z0-9]*(\.[a-zA-Z0-9_]+)+$/;
const extraArgs = []; // { key, args, where }
const missingArgs = []; // { key, args, where }
const unusedPlaceholders = []; // { key, where }
let scannedCalls = 0;

/** 从 `(` 之后找到匹配的 `)`，跳过字符串，返回调用实参文本 */
function argsText(text, openParenIndex) {
  let i = openParenIndex + 1;
  let depth = 1;
  const start = i;
  while (i < text.length && depth > 0) {
    const ch = text[i];
    if (ch === "'") {
      i += 1;
      while (i < text.length && !(text[i] === "'" && text[i - 1] !== '\\')) i += 1;
      i += 1;
      continue;
    }
    if (ch === '"') {
      i += 1;
      while (i < text.length && !(text[i] === '"' && text[i - 1] !== '\\')) i += 1;
      i += 1;
      continue;
    }
    if (ch === '(' || ch === '[' || ch === '{') depth += 1;
    else if (ch === ')' || ch === ']' || ch === '}') depth -= 1;
    i += 1;
  }
  return text.slice(start, i - 1);
}

/** 实参文本里的 map 顶层键名；不是 map 字面量（变量/省略）返回 null。
 *  只看顶层条目（depth===1），避免把嵌套 map 的键、三元表达式的 ` : ` 误当占位符名。 */
function mapArgNames(text) {
  const s = text.trim();
  if (!s.startsWith('{')) return null;
  const names = new Set();
  const n = s.length;
  let i = 1;
  let depth = 1;
  let expectKey = true;
  while (i < n && depth > 0) {
    const ch = s[i];
    if (ch === "'" || ch === '"') {
      const quote = ch;
      i += 1;
      const start = i;
      while (i < n && !(s[i] === quote && s[i - 1] !== '\\')) i += 1;
      const str = s.slice(start, i);
      i += 1;
      let j = i;
      while (j < n && /\s/.test(s[j])) j += 1;
      if (expectKey && depth === 1 && s[j] === ':') {
        names.add(str);
        expectKey = false;
        i = j + 1;
      }
      continue;
    }
    if (ch === '(' || ch === '[' || ch === '{') {
      depth += 1;
      i += 1;
      continue;
    }
    if (ch === ')' || ch === ']' || ch === '}') {
      depth -= 1;
      i += 1;
      if (depth === 1) expectKey = true; // 嵌套结构结束，回到顶层条目边界
      continue;
    }
    if (ch === ',') {
      if (depth === 1) expectKey = true;
      i += 1;
      continue;
    }
    if (depth === 1 && expectKey && /[A-Za-z_]/.test(ch)) {
      const start = i;
      while (i < n && /[A-Za-z0-9_]/.test(s[i])) i += 1;
      const name = s.slice(start, i);
      let j = i;
      while (j < n && /\s/.test(s[j])) j += 1;
      if (s[j] === ':') {
        names.add(name);
        expectKey = false;
        i = j + 1;
      }
      continue;
    }
    i += 1;
  }
  return names;
}

function checkCall(key, args, where) {
  if (!KEY_RE.test(key)) return;
  const holders = declared.get(key);
  if (!holders) return; // 缺键由 i18n-keys-check 负责
  scannedCalls += 1;
  const names = mapArgNames(args);
  const loc = `${where}`;
  if (names === null) {
    if (holders.size > 0) unusedPlaceholders.push({ key, where: loc });
    return;
  }
  for (const n of names) {
    if (!holders.has(n)) extraArgs.push({ key, arg: n, where: loc });
  }
  for (const h of holders) {
    if (!names.has(h)) missingArgs.push({ key, arg: h, where: loc });
  }
}

function walk(dir) {
  const abs = path.join(root, dir);
  if (!fs.existsSync(abs)) return;
  for (const entry of fs.readdirSync(abs, { withFileTypes: true })) {
    const rel = `${dir}/${entry.name}`;
    if (entry.isDirectory()) {
      walk(rel);
      continue;
    }
    if (!entry.name.endsWith('.dart')) continue;
    const text = fs.readFileSync(path.join(root, rel), 'utf-8');
    const code = text.replace(/\/\*[\s\S]*?\*\//g, '').replace(/\/\/[^\n]*/g, '');
    const where = (idx) => `${rel}:${code.slice(0, idx).split('\n').length}`;

    // tr('key', {...})
    for (const call of code.matchAll(/\btr\s*\(/g)) {
      const open = call.index + call[0].length - 1;
      const args = argsText(code, open);
      const keyMatch = args.match(/^\s*'([^']*)'/);
      if (!keyMatch) continue; // 动态键 / 变量键
      const key = keyMatch[1];
      if (key.includes('$')) continue;
      const rest = args.slice(keyMatch[0].length);
      checkCall(key, rest.replace(/^\s*,/, ''), where(call.index));
    }

    // 'key'.tr({...})
    for (const call of code.matchAll(/'([a-z][a-zA-Z0-9_.]*)'\.tr\s*\(/g)) {
      const key = call[1];
      if (key.includes('$')) continue;
      const open = call.index + call[0].length - 1;
      checkCall(key, argsText(code, open), where(call.index));
    }
  }
}

for (const dir of SCAN_DIRS) walk(dir);

const errors = [];
for (const e of extraArgs) {
  errors.push(`  ${e.key.padEnd(30)} 实参 {${e.arg}} 在文案里没有占位符（值会被丢弃）  ${e.where}`);
}
for (const e of missingArgs) {
  errors.push(`  ${e.key.padEnd(30)} 缺实参 {${e.arg}}（界面会显示 {${e.arg}}）            ${e.where}`);
}

if (process.argv.includes('--json')) {
  console.log(JSON.stringify({ scannedCalls, extraArgs, missingArgs, unusedPlaceholders }, null, 2));
} else {
  if (errors.length) {
    console.error(`[i18n.ph] 占位符不匹配 ${errors.length} 处（扫描 ${scannedCalls} 个调用）：`);
    for (const line of errors) console.error(line);
  }
  if (unusedPlaceholders.length) {
    console.error(
      `\n[i18n.ph] 另有 ${unusedPlaceholders.length} 处「文案有占位符、调用没传 map」（警告，不判失败）：`,
    );
    for (const e of unusedPlaceholders.slice(0, 10)) {
      console.error(`  ${e.key.padEnd(30)} ${e.where}`);
    }
  }
  if (!errors.length) {
    console.log(
      `[i18n.ph] ${scannedCalls} 个调用，实参与占位符全部匹配` +
        (unusedPlaceholders.length ? `（${unusedPlaceholders.length} 条警告）` : ''),
    );
  }
}

process.exit(errors.length ? 1 : 0);