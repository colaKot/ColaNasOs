/**
 * compat 文案缺键检查。
 *
 * `features/discover` 与 `features/music` 历史上有两套独立中文表，用法是
 * `'some_key'.tr` / `'some_key'.trParams(...)`。这些文案现已并入
 * `contracts/i18n.json`（zh-CN / en-US 双语），但调用点仍是字符串字面量，
 * 不走 `tr('key')`，所以 `i18n.keys.check` 扫不到。
 *
 * 这里静态扫描所有字面量调用，与契约逐一对账：键必须登记在 contracts/i18n.json，
 * 且 zh-CN / en-US 两份语言包都要有非空译文。
 *
 * 用法：node tool/check/compat-i18n-check.js
 */
const fs = require('node:fs');
const path = require('node:path');

const root = path.resolve(__dirname, '../..');
const groups = [
  {
    name: 'discover',
    dir: path.join(root, 'apps/colanas_os/lib/features/discover'),
    table: null,
  },
  {
    name: 'music',
    dir: path.join(root, 'apps/colanas_os/lib/features/music'),
    table: null,
  },
];

const registry = JSON.parse(
  fs.readFileSync(path.join(root, 'contracts', 'i18n.json'), 'utf-8'),
).keys;
const known = new Set(Object.keys(registry));
const zh = JSON.parse(
  fs.readFileSync(path.join(root, 'contracts', 'messages', 'zh-CN.json'), 'utf-8'),
).messages;
const en = JSON.parse(
  fs.readFileSync(path.join(root, 'contracts', 'messages', 'en-US.json'), 'utf-8'),
).messages;

function walk(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, out);
    else if (e.isFile() && p.endsWith('.dart')) out.push(p);
  }
  return out;
}

const callRe = /'([A-Za-z0-9_.-]+)'\.(tr|trParams)\b/g;
let missingTotal = 0;

for (const g of groups) {
  const used = new Map(); // key -> 首次出现的文件:行
  for (const file of walk(g.dir)) {
    const lines = fs.readFileSync(file, 'utf-8').split(/\r?\n/);
    lines.forEach((line, i) => {
      const trimmed = line.trim();
      // 跳过文档注释 / 行注释，里面常有示例写法
      if (trimmed.startsWith('//') || trimmed.startsWith('*')) return;
      for (const m of line.matchAll(callRe)) {
        if (!used.has(m[1])) {
          used.set(m[1], `${path.relative(root, file)}:${i + 1}`);
        }
      }
    });
  }
  const missing = [...used].filter(
    ([k]) => !known.has(k) || !zh[k] || !en[k],
  );
  missingTotal += missing.length;
  if (missing.length === 0) {
    console.log(`[compat-i18n] ${g.name}: ${used.size} 个 key 全部命中 contracts`);
  } else {
    console.error(`[compat-i18n] ${g.name}: 缺 ${missing.length} 个契约键 / 译文`);
    for (const [k, at] of missing) {
      const why = !known.has(k) ? '未登记' : !zh[k] ? '缺 zh-CN' : '缺 en-US';
      console.error(`  - ${k} (${why})  (${at})`);
    }
  }
}

if (missingTotal > 0) {
  console.error(`[compat-i18n] 共 ${missingTotal} 个问题`);
  process.exit(1);
}
console.log('[compat-i18n] ok');
