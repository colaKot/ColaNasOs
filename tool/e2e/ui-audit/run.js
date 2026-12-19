#!/usr/bin/env node
/**
 * UI 巡览总控：按布局 × 尺寸逐个跑 run-walk.js，再对每个 result.json 跑 assert.js。
 *
 * 前置条件：
 *   - 有一个在跑的服务端（默认 http://127.0.0.1:7788）；
 *   - token 取 `COLANAS_AUDIT_TOKEN` 环境变量、`--token=`，或本机客户端设置里的 `auth.token`；
 *   - 仓库已构建 Web（`apps/colanas_os/build/web` 或服务端安装版自带的 resources/web）。
 *
 * 用法：
 *   npm run ui:audit                         # singleSidebar 1440x900
 *   npm run ui:audit:full                    # 5 布局 @1440 + singleSidebar @1024/648
 *   node tool/e2e/ui-audit/run.js --layouts=singleSidebar --sizes=1440x900 --only=photo,video
 */
'use strict';

const path = require('node:path');
const { spawnSync } = require('node:child_process');

const here = __dirname;
const argv = process.argv.slice(2);
const args = {};
for (let i = 0; i < argv.length; i++) {
  const m = /^--([^=]+)(?:=(.*))?$/.exec(argv[i]);
  if (!m) continue;
  if (m[2] !== undefined) args[m[1]] = m[2];
  else if (i + 1 < argv.length && !argv[i + 1].startsWith('--')) args[m[1]] = argv[++i];
  else args[m[1]] = true;
}

let pairs;
if (args.layouts || args.sizes) {
  const layouts = String(args.layouts || 'singleSidebar').split(',').map((s) => s.trim()).filter(Boolean);
  const sizes = String(args.sizes || '1440x900').split(',').map((s) => s.trim()).filter(Boolean);
  pairs = [];
  for (const l of layouts) for (const s of sizes) pairs.push({ layout: l, size: s });
} else if (args.full) {
  pairs = [
    ...['sideDouble', 'topBar', 'sideFlyout', 'singleSidebar', 'dock'].map((l) => ({ layout: l, size: '1440x900' })),
    { layout: 'singleSidebar', size: '1024x768' },
    { layout: 'singleSidebar', size: '648x883' },
  ];
} else {
  pairs = [{ layout: String(args.layout || 'singleSidebar'), size: String(args.size || '1440x900') }];
}

let failed = 0;
for (const { layout, size } of pairs) {
  const [w, h] = size.split('x').map(Number);
  const outName = `${layout}-${w}x${h}`;
  const walkArgs = [path.join(here, 'run-walk.js'), `--layout=${layout}`, `--width=${w}`, `--height=${h}`, `--out=${outName}`];
  if (args.only) walkArgs.push(`--only=${args.only}`);
  if (args.baseUrl) walkArgs.push(`--baseUrl=${args.baseUrl}`);
  if (args.token) walkArgs.push(`--token=${args.token}`);
  console.log(`\n[ui:audit] === ${outName} ===`);
  const walk = spawnSync(process.execPath, walkArgs, { stdio: 'inherit', cwd: path.resolve(here, '..', '..', '..'), timeout: 900_000 });
  if (walk.status !== 0) console.log(`[ui:audit] run-walk exit=${walk.status}`);
  const resultFile = path.join(here, '..', '..', 'tmp', 'ui-audit-out', outName, 'result.json');
  const check = spawnSync(process.execPath, [path.join(here, 'assert.js'), resultFile], { stdio: 'inherit', timeout: 60_000 });
  if (check.status !== 0) failed += 1;
}

console.log(`\n[ui:audit] 完成 ${pairs.length} 轮，${pairs.length - failed} 轮通过，${failed} 轮有失败项`);
process.exit(failed ? 1 : 0);