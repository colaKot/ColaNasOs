#!/usr/bin/env node
/**
 * UI 巡览断言（配合 run-walk.js 的 result.json）。
 *
 * 判定口径：
 *   fail  1) 访问失败（找不到 App / 二级项 / 超时）
 *         2) 任何 console error
 *         3) 任一接口返回 5xx（4xx 允许：权限限制页如非管理员的 AI 接入）
 *         4) 页面上出现未知 i18n 键（形如 `sync.menu.group` 且不在 contracts/i18n.json）
 *         5) 截图空白/过小（bytes < 5000）
 *   warn  首次内容 > 800ms、稳定 > 2500ms、列表项超出视口（可能是轮播）
 *
 * 用法：node tool/e2e/ui-audit/assert.js <result.json> [--json]
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '..', '..', '..');
const file = process.argv[2];
if (!file) {
  console.error('usage: node assert.js <result.json>');
  process.exit(2);
}
const r = JSON.parse(fs.readFileSync(file, 'utf8'));

let known = new Set();
try {
  const reg = JSON.parse(fs.readFileSync(path.join(root, 'contracts', 'i18n.json'), 'utf8'));
  known = new Set(Object.keys(reg.keys || {}));
} catch {
  /* 没有契约时跳过 i18n 断言 */
}

const fails = [];
const warns = [];
const visits = r.visits || [];
const KEY_RE = /\b[a-z][a-zA-Z0-9]*(?:\.[a-zA-Z_][a-zA-Z0-9_]*){2,}\b/g;

for (const v of visits) {
  const name = `${v.appLabel || v.app || '?'} / ${v.itemLabel || v.itemId || '-'}`;
  if (!v.ok) {
    fails.push(`[访问失败] ${name}: ${v.error || 'unknown'}`);
    continue;
  }
  const cons = v.consoleErrors || [];
  if (cons.length) {
    fails.push(`[console] ${name}: ${cons.slice(0, 2).map((c) => c.message || JSON.stringify(c)).join(' | ')}`);
  }
  const api5xx = (v.apiErrors || []).filter((e) => Number(e.status) >= 500);
  if (api5xx.length) {
    const uniq = [...new Set(api5xx.map((e) => `${e.method || 'GET'} ${e.path} ${e.status}`))];
    fails.push(`[5xx] ${name}: ${uniq.join(', ')}`);
  }
  if (v.shot && typeof v.shot.bytes === 'number' && v.shot.bytes < 5000) {
    fails.push(`[空白截图] ${name}: bytes=${v.shot.bytes}`);
  }
  const bad = new Set();
  if (known.size) {
    for (const n of v.nodes || []) {
      const t = String(n.text || '').trim();
      // 只认「整段文本就是一个合法键形」的节点：片名 / 路径 / 域名会被拼进长句里，不能误报
      if (!t || t.length > 80) continue;
      if (!/^[a-z][a-zA-Z0-9]*(?:\.[a-zA-Z_][a-zA-Z0-9_]*){2,}$/.test(t)) continue;
      if (/\.(com|net|cn|org|io|dev|app)$/i.test(t)) continue;
      if (!known.has(t)) bad.add(t);
    }
    if (bad.size) fails.push(`[裸 i18n 键] ${name}: ${[...bad].slice(0, 5).join(', ')}`);
  }
  if (typeof v.firstContentMs === 'number' && v.firstContentMs > 800) {
    warns.push(`[慢首屏] ${name}: first=${v.firstContentMs}ms`);
  }
  if (typeof v.settledMs === 'number' && v.settledMs > 2500) {
    warns.push(`[慢稳定] ${name}: settled=${v.settledMs}ms`);
  }
}

const total = visits.length;
const okCount = visits.filter((v) => v.ok).length;
console.log(`[ui:audit] visits=${total} ok=${okCount} fail=${fails.length} warn=${warns.length}`);
for (const f of fails) console.log('  [FAIL] ' + f);
for (const w of warns.slice(0, 30)) console.log('  [WARN] ' + w);
if (warns.length > 30) console.log(`  ... 还有 ${warns.length - 30} 条性能警告`);

if (process.argv.includes('--json')) {
  console.log(JSON.stringify({ total, ok: okCount, fails, warns }, null, 2));
}
process.exit(fails.length || total === 0 ? 1 : 0);