#!/usr/bin/env node
/**
 * colanas CLI 命令清单一致性：
 *   - contracts/cli-commands.json 是单一真源；
 *   - CLI 的 `schema` 输出（tool/cli/colanas_core.js 的命令表）必须与清单一致：
 *     name / group / legacy / description / positional args / parameters / required；
 *   - 29 个原 MCP 工具命令必须齐全（content 12 + dev 7 + test 10），另加 6 个通用命令。
 *
 * 用法：node tool/check/cli-commands.js
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const { execFileSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');
const manifest = JSON.parse(fs.readFileSync(path.join(root, 'contracts', 'cli-commands.json'), 'utf8'));
const cli = path.join(root, 'tool', 'cli', 'colanas_cli.js');

let actual;
try {
  const out = execFileSync(process.execPath, [cli, 'schema'], { cwd: root, encoding: 'utf8' });
  actual = JSON.parse(String(out).trim());
} catch (e) {
  console.error('[FAIL] 无法运行 colanas schema：' + String((e && e.message) || e));
  process.exit(1);
}

const problems = [];
const expected = manifest.commands || [];
const got = actual.commands || [];
if (expected.length !== got.length) {
  problems.push(`命令数量不一致：清单 ${expected.length} 条，实现 ${got.length} 条`);
}
const gotMap = new Map(got.map((c) => [c.name, c]));
const expMap = new Map(expected.map((c) => [c.name, c]));
for (const name of expMap.keys()) {
  if (!gotMap.has(name)) problems.push(`清单登记但实现缺失：${name}`);
}
for (const name of gotMap.keys()) {
  if (!expMap.has(name)) problems.push(`实现有但清单未登记：${name}`);
}
const sameSet = (a, b) => {
  const x = [...(a || [])].map(String).sort();
  const y = [...(b || [])].map(String).sort();
  return x.length === y.length && x.every((v, i) => v === y[i]);
};
for (const [name, ex] of expMap) {
  const ac = gotMap.get(name);
  if (!ac) continue;
  if (ex.group !== ac.group) problems.push(`${name}: group 不一致（清单 ${ex.group} ≠ 实现 ${ac.group}）`);
  if ((ex.legacy || null) !== (ac.legacy || null)) problems.push(`${name}: legacy 不一致（清单 ${ex.legacy} ≠ 实现 ${ac.legacy}）`);
  if ((ex.description || '') !== (ac.description || '')) problems.push(`${name}: description 不一致`);
  if (!sameSet(ex.args, ac.args)) problems.push(`${name}: 位置参数不一致（清单 ${JSON.stringify(ex.args)} ≠ 实现 ${JSON.stringify(ac.args)}）`);
  if (!sameSet(ex.parameters, ac.parameters)) problems.push(`${name}: 参数列表不一致（清单 ${JSON.stringify(ex.parameters)} ≠ 实现 ${JSON.stringify(ac.parameters)}）`);
  if (!sameSet(ex.required, ac.required)) problems.push(`${name}: 必填参数不一致（清单 ${JSON.stringify(ex.required)} ≠ 实现 ${JSON.stringify(ac.required)}）`);
}

const counts = { content: 0, dev: 0, test: 0, utility: 0 };
for (const c of got) counts[c.group] = (counts[c.group] || 0) + 1;
if (counts.content !== 12) problems.push(`content 组应为 12 条（原产品内容 6 + 相册 6），实际 ${counts.content}`);
if (counts.dev !== 7) problems.push(`dev 组应为 7 条，实际 ${counts.dev}`);
if (counts.test !== 10) problems.push(`test 组应为 10 条，实际 ${counts.test}`);
if (counts.utility !== 6) problems.push(`utility 组应为 6 条，实际 ${counts.utility}`);
const legacyCount = got.filter((c) => c.legacy).length;
if (legacyCount !== 29) problems.push(`应覆盖原 MCP 的 29 个工具，实际 ${legacyCount}`);
const legacyNames = new Set(got.filter((c) => c.legacy).map((c) => c.legacy));
if (legacyNames.size !== legacyCount) problems.push('legacy 工具名有重复');

if (problems.length > 0) {
  console.error('[FAIL] CLI 命令清单不一致：');
  for (const p of problems) console.error('  - ' + p);
  process.exit(1);
}

console.log(
  `[OK] CLI 命令清单一致：${Object.keys(counts).length} 组，${got.length} 条命令（${legacyCount} 个工具命令 + ${counts.utility} 个通用命令）`,
);