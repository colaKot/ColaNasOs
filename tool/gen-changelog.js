#!/usr/bin/env node
/**
 * 更新日志（仅正式大版本 X.Y.0）：
 *   - 单一真源：contracts/changelog.json
 *   - 生成物：apps/colanas_os/lib/features/update/changelog_data.g.dart
 *
 * 用法：
 *   node tool/gen-changelog.js            从 contracts/changelog.json 生成 Dart 常量
 *   node tool/gen-changelog.js --check    校验生成物与真源一致（verify / 门禁用）
 *   node tool/gen-changelog.js --bump     发大版本（package.json 版本为 X.Y.0）时，从上一个
 *                                         正式 tag 之后的 git 提交生成一条草稿追加到清单顶部，
 *                                         供人工微调后随版本提交（随后再跑一次生成 Dart）
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const root = path.join(__dirname, '..');
const srcPath = path.join(root, 'contracts', 'changelog.json');
const outPath = path.join(
  root,
  'apps',
  'colanas_os',
  'lib',
  'features',
  'update',
  'changelog_data.g.dart',
);

const CATEGORIES = ['feat', 'fix', 'perf', 'breaking', 'upgrade'];
const LEGACY = 'other';

const args = process.argv.slice(2);
const checkOnly = args.includes('--check');
const bump = args.includes('--bump');

function readList() {
  const raw = JSON.parse(fs.readFileSync(srcPath, 'utf-8'));
  if (!Array.isArray(raw)) throw new Error('contracts/changelog.json 顶层必须是数组');
  return raw;
}

function checkEntry(entry) {
  const label = entry && entry.version ? `v${entry.version}` : '(未知版本)';
  if (!entry || typeof entry.version !== 'string' || !/^\d+\.\d+\.\d+$/.test(entry.version)) {
    throw new Error(`${label}: version 必须是 X.Y.Z`);
  }
  if (!Array.isArray(entry.changes)) throw new Error(`${label}: changes 必须是数组`);
  for (const [i, c] of entry.changes.entries()) {
    if (typeof c === 'string') continue; // 旧格式兜底：纯字符串条目
    if (!Array.isArray(c) || c.length < 2) {
      throw new Error(`${label}: changes[${i}] 应为 [分类, 标题, 说明] 或字符串`);
    }
    const [cat, title, desc = ''] = c;
    if (cat !== LEGACY && !CATEGORIES.includes(cat)) {
      throw new Error(`${label}: changes[${i}] 分类非法：${cat}`);
    }
    if (typeof title !== 'string' || typeof desc !== 'string') {
      throw new Error(`${label}: changes[${i}] 标题与说明必须是字符串`);
    }
  }
}

function compareVersionDesc(a, b) {
  const pa = String(a.version).split('.').map(Number);
  const pb = String(b.version).split('.').map(Number);
  for (let i = 0; i < 3; i++) {
    if (pa[i] !== pb[i]) return pb[i] - pa[i];
  }
  return 0;
}

function dartStr(s) {
  return `'${String(s).replace(/\\/g, '\\\\').replace(/'/g, "\\'").replace(/\n/g, '\\n')}'`;
}

function emitDart(list) {
  const lines = [
    '// AUTO-GENERATED. DO NOT EDIT.',
    '// source: contracts/changelog.json',
    '// regenerate: npm run changelog:gen',
    '',
    '/// 更新日志原始数据（仅正式版本 X.Y.0，按版本从新到旧）。',
    'const List<Map<String, Object>> kRawChangelog = [',
  ];
  for (const entry of list) {
    lines.push('  {');
    lines.push(`    'version': ${dartStr(entry.version)},`);
    lines.push(`    'date': ${dartStr(entry.date || '')},`);
    lines.push("    'changes': [");
    for (const c of entry.changes) {
      if (typeof c === 'string') {
        lines.push(`      ${dartStr(c)},`);
      } else {
        const [cat, title, desc = ''] = c;
        lines.push(`      [${dartStr(cat)}, ${dartStr(title)}, ${dartStr(desc)}],`);
      }
    }
    lines.push('    ],');
    lines.push('  },');
  }
  lines.push('];', '');
  return lines.join('\n');
}

function git(...gitArgs) {
  return execFileSync('git', gitArgs, { cwd: root, encoding: 'utf-8' }).trim();
}

function classify(subject) {
  const m = /^([a-zA-Z]+)(\([^)]*\))?(!)?:\s*(.+)$/.exec(subject);
  if (!m) return null;
  const [, type, , bang, rest] = m;
  const lower = rest.toLowerCase();
  let cat;
  switch (type.toLowerCase()) {
    case 'feat':
      cat = bang ? 'breaking' : 'feat';
      break;
    case 'fix':
      cat = 'fix';
      break;
    case 'perf':
    case 'refactor':
      cat = 'perf';
      break;
    default:
      return null;
  }
  if (/(升级|重装|卸载|重新安装|需卸载|install)/.test(lower)) cat = 'upgrade';
  const title = rest.length > 18 ? rest.slice(0, 18) : rest;
  return [cat, title, rest];
}

function buildDraft() {
  const pkg = JSON.parse(fs.readFileSync(path.join(root, 'package.json'), 'utf-8'));
  const version = pkg.version;
  if (!/^\d+\.\d+\.0$/.test(version)) {
    console.log(`[changelog] 当前版本 ${version} 不是正式大版本（X.Y.0），跳过 --bump`);
    return;
  }
  const list = readList();
  if (list.some((e) => e.version === version)) {
    console.log(`[changelog] v${version} 已存在于 contracts/changelog.json，不重复生成`);
    return;
  }
  let prevTag;
  try {
    const tags = git('tag', '--sort=version:refname')
      .split(/\r?\n/)
      .filter((t) => /^v\d+\.\d+\.0$/.test(t) && t !== `v${version}`);
    prevTag = tags[tags.length - 1] || '';
  } catch {
    prevTag = '';
  }
  const range = prevTag ? `${prevTag}..HEAD` : 'HEAD';
  let subjects;
  try {
    subjects = git('log', '--no-merges', '--pretty=%s', range)
      .split(/\r?\n/)
      .map((s) => s.trim())
      .filter(Boolean);
  } catch {
    subjects = [];
  }
  const seen = new Set();
  const changes = [];
  for (const s of subjects) {
    const item = classify(s);
    if (!item) continue;
    const key = item[1];
    if (seen.has(key)) continue;
    seen.add(key);
    changes.push(item);
  }
  if (changes.length === 0) {
    changes.push(['feat', '版本更新', '']);
  }
  const now = new Date();
  const pad = (n) => String(n).padStart(2, '0');
  const date = `${now.getFullYear()}-${pad(now.getMonth() + 1)}-${pad(now.getDate())}`;
  const entry = { version, date, changes };
  list.unshift(entry);
  list.sort(compareVersionDesc);
  fs.writeFileSync(srcPath, JSON.stringify(list, null, 2) + '\n', 'utf-8');
  console.log(
    `[changelog] 已生成 v${version} 草稿（${changes.length} 条，来源 ${range}），请人工微调后提交`,
  );
}

if (bump) {
  buildDraft();
}

const list = readList();
for (const entry of list) checkEntry(entry);
const sorted = [...list].sort(compareVersionDesc);
if (sorted.some((e, i) => e !== list[i])) {
  throw new Error('contracts/changelog.json 版本顺序必须从新到旧');
}
const out = emitDart(list);
if (checkOnly) {
  const cur = fs.existsSync(outPath) ? fs.readFileSync(outPath, 'utf-8') : '';
  if (cur !== out) {
    console.error(
      '[changelog] changelog_data.g.dart 与 contracts/changelog.json 不一致，请运行 npm run changelog:gen',
    );
    process.exit(1);
  }
  console.log(`[changelog] OK（${list.length} 个正式版本）`);
} else {
  fs.writeFileSync(outPath, out, 'utf-8');
  console.log(`[changelog] 已生成 ${path.relative(root, outPath)}（${list.length} 个正式版本）`);
}
