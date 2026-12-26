#!/usr/bin/env node
/**
 * 冻结服务端 parity 基线（P0-T2）。
 *
 * 产物（全部写入 Rust/parity/）：
 *   openapi.v1.15.0.json   契约规范（contracts/openapi.json 的原样副本）
 *   schema_v143.sql        干净 v1.15.0 库的 schema 快照（表/索引/视图/触发器）
 *   migrations_v143.txt    干净库 _migrations 的 id 列表（按应用顺序，一行一个）
 *   env_vars.txt           src/kernel/sidecars/electron 中 process.env.* 去重名（133）
 *   task_types.txt         20 个后台任务类型原名
 *   routes_inventory.json  517 可见操作 + 隐藏路由（73 处定义 / 71 条路径）+ 静态兜底
 *   golden/manifest.json   AI/媒体 golden 样本清单（样本不入 git）
 *   SHA256SUMS             以上文件的 sha256
 *
 * 用法：
 *   node tool/parity/freeze.js           重新生成
 *   node tool/parity/freeze.js --check   校验现有 parity 文件未被改动
 *   node tool/parity/freeze.js --db=...  指定一个「已跑完迁移」的 sqlite 文件（默认取模板库）
 */
'use strict';

const fs = require('node:fs');
const path = require('node:path');
const os = require('node:os');
const crypto = require('node:crypto');
const { spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');
const parityDir = path.join(root, 'Rust', 'parity');
const appVersion = require(path.join(root, 'package.json')).version;

const TASK_TYPES = [
  'files.index',
  'music.scan',
  'offline.encode',
  'photo.ai.scan',
  'photo.scan',
  'pt.download-sync',
  'pt.favorite-scan',
  'pt.subscription',
  'video.actor.avatarCache',
  'video.actor.gfriendsThumbs',
  'video.actor.profile',
  'video.actor.thumbs',
  'video.actor.tmdbThumbs',
  'video.items.delete',
  'video.scan',
  'video.scrape.auto',
  'video.scrape.progress',
  'video.subtitle.fetch',
  'video.trickplay',
  'video.trickplay.relocate',
];

const SHA256_PATH = path.join(parityDir, 'SHA256SUMS');

function sha256File(p) {
  return crypto.createHash('sha256').update(fs.readFileSync(p)).digest('hex');
}

function rel(p) {
  return path.relative(root, p).replace(/\\/g, '/');
}

function walk(dir, out = []) {
  for (const e of fs.readdirSync(dir, { withFileTypes: true })) {
    if (e.name === 'node_modules' || e.name === 'dist' || e.name === 'target') continue;
    const p = path.join(dir, e.name);
    if (e.isDirectory()) walk(p, out);
    else out.push(p);
  }
  return out;
}

// ---------------------------------------------------------------------------
// --check：只校验 SHA256SUMS 列出的文件
// ---------------------------------------------------------------------------
if (process.argv.includes('--check')) {
  if (!fs.existsSync(SHA256_PATH)) {
    console.error('[parity] 缺少 Rust/parity/SHA256SUMS，请先运行 node tool/parity/freeze.js');
    process.exit(1);
  }
  const lines = fs
    .readFileSync(SHA256_PATH, 'utf8')
    .split(/\r?\n/)
    .filter(Boolean);
  let bad = 0;
  for (const line of lines) {
    const m = /^([0-9a-f]{64}) {2}(.+)$/.exec(line);
    if (!m) {
      console.error('[parity] 坏行：' + line);
      bad++;
      continue;
    }
    const p = path.join(parityDir, m[2]);
    if (!fs.existsSync(p)) {
      console.error('[parity] 缺失：' + m[2]);
      bad++;
      continue;
    }
    if (sha256File(p) !== m[1]) {
      console.error('[parity] 摘要不符：' + m[2]);
      bad++;
    }
  }
  if (bad > 0) {
    console.error(`[parity] FAIL：${bad} 个文件与冻结基线不一致`);
    process.exit(1);
  }
  console.log(`[parity] OK：${lines.length} 个基线文件一致（v${appVersion}）`);
  process.exit(0);
}

// ---------------------------------------------------------------------------
// 1. 定位「已跑完迁移」的干净库
// ---------------------------------------------------------------------------
function resolveTemplateDb() {
  const arg = process.argv.find((a) => a.startsWith('--db='));
  if (arg) {
    const p = arg.slice('--db='.length);
    if (!fs.existsSync(p)) throw new Error('--db 指定的文件不存在：' + p);
    return { dbPath: p, migrations: null };
  }
  const fromEnv = process.env.COLANAS_KERNEL_TEMPLATE;
  if (fromEnv && fs.existsSync(path.join(fromEnv, 'colanas.sqlite'))) {
    return { dbPath: path.join(fromEnv, 'colanas.sqlite'), migrations: null };
  }
  const r = spawnSync(process.execPath, [path.join(root, 'tool', 'gen-kernel-template.js')], {
    cwd: root,
    encoding: 'utf8',
    env: process.env,
  });
  const line = String(r.stdout || '')
    .trim()
    .split(/\r?\n/)
    .filter((l) => l.trim())
    .pop();
  if (r.status !== 0 || !line || !fs.existsSync(path.join(line.trim(), 'colanas.sqlite'))) {
    throw new Error('无法定位内核模板库：' + (r.stderr || r.stdout || '').slice(0, 500));
  }
  return { dbPath: path.join(line.trim(), 'colanas.sqlite'), migrations: null };
}

// ---------------------------------------------------------------------------
// 2. 从 sqlite 库导出 schema 与迁移
// ---------------------------------------------------------------------------
function dumpSchema(dbPath) {
  // node:sqlite 在 Node 22 是实验 API，会打一行 ExperimentalWarning 到 stderr；无碍
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(dbPath, { readOnly: true });
  try {
    const rows = db
      .prepare('select type, name, tbl_name, sql from sqlite_master where sql is not null')
      .all();

    const virtuals = rows.filter((r) => r.type === 'table' && /^\s*CREATE\s+VIRTUAL/i.test(r.sql));
    const shadowSuffix = ['_data', '_idx', '_docsize', '_config', '_content'];
    const isShadow = (name) => virtuals.some((v) => shadowSuffix.some((s) => name === v.name + s));

    const order = { table: 0, index: 1, view: 2, trigger: 3 };
    const kept = rows
      .filter((r) => !(r.type === 'table' && isShadow(r.name)))
      .filter((r) => r.name !== 'sqlite_sequence' && !r.name.startsWith('sqlite_stat'))
      .sort((a, b) => {
        const d = (order[a.type] ?? 9) - (order[b.type] ?? 9);
        return d !== 0 ? d : a.name.localeCompare(b.name);
      });

    const sql =
      `-- ColaNasOs schema baseline (clean v${appVersion} database, generated by tool/parity/freeze.js)\n` +
      `-- tables=${kept.filter((r) => r.type === 'table').length} indexes=${kept.filter((r) => r.type === 'index').length} views=${kept.filter((r) => r.type === 'view').length} triggers=${kept.filter((r) => r.type === 'trigger').length}\n` +
      `PRAGMA foreign_keys=OFF;\nBEGIN;\n` +
      kept.map((r) => String(r.sql).trim().replace(/;?$/, ';')).join('\n') +
      `\nCOMMIT;\n`;

    const migrations = db
      .prepare('select id from _migrations order by rowid')
      .all()
      .map((r) => r.id);

    const tableCount = kept.filter((r) => r.type === 'table').length;
    return {
      sql,
      migrations,
      stats: {
        tables: tableCount,
        virtualTables: virtuals.length,
        indexes: kept.filter((r) => r.type === 'index').length,
        views: kept.filter((r) => r.type === 'view').length,
        triggers: kept.filter((r) => r.type === 'trigger').length,
        migrations: migrations.length,
      },
    };
  } finally {
    db.close();
  }
}

// ---------------------------------------------------------------------------
// 3. routes_inventory：OpenAPI 可见操作 + 源码隐藏路由（TS AST）
// ---------------------------------------------------------------------------
function scanHiddenRoutes() {
  const ts = require('typescript');
  const files = [...walk(path.join(root, 'kernel')), ...walk(path.join(root, 'src', 'modules'))].filter(
    (f) => f.endsWith('.ts') && !f.endsWith('.d.ts'),
  );
  const methods = new Set(['get', 'post', 'put', 'delete', 'patch', 'all', 'head', 'options']);
  const out = [];

  const propName = (p) => {
    if (!p.name) return null;
    if (ts.isIdentifier(p.name) || ts.isStringLiteral(p.name)) return p.name.text;
    return null;
  };
  const objectHasTrue = (obj, key) =>
    obj.properties.some(
      (p) =>
        ts.isPropertyAssignment(p) &&
        propName(p) === key &&
        p.initializer.kind === ts.SyntaxKind.TrueKeyword,
    );
  const isHiddenArg = (node) => {
    if (!node) return false;
    if (ts.isCallExpression(node) && ts.isIdentifier(node.expression) && node.expression.text === 'hidden')
      return true;
    // secured('scope', { schema: { hide: true } })、hidden(...) 之类的包装调用：递归看实参
    if (ts.isCallExpression(node)) return node.arguments.some((a) => isHiddenArg(a));
    if (ts.isIdentifier(node) && node.text === 'hidden') return true;
    if (ts.isObjectLiteralExpression(node)) {
      for (const p of node.properties) {
        if (
          ts.isPropertyAssignment(p) &&
          propName(p) === 'schema' &&
          ts.isObjectLiteralExpression(p.initializer) &&
          objectHasTrue(p.initializer, 'hide')
        )
          return true;
      }
    }
    return false;
  };
  const isWebsocketArg = (node) =>
    !!node &&
    ts.isObjectLiteralExpression(node) &&
    node.properties.some(
      (p) =>
        ts.isPropertyAssignment(p) &&
        propName(p) === 'websocket' &&
        p.initializer.kind === ts.SyntaxKind.TrueKeyword,
    );
  const scopeOf = (node) => {
    // secured('scope', opts) / hidden('scope', opts) 的 scope 在第一个字符串实参上
    if (node && ts.isCallExpression(node)) {
      const a0 = node.arguments[0];
      if (a0 && ts.isStringLiteral(a0)) return a0.text;
      for (const a of node.arguments) {
        const s = scopeOf(a);
        if (s) return s;
      }
      return undefined;
    }
    if (!node || !ts.isObjectLiteralExpression(node)) return undefined;
    for (const p of node.properties) {
      if (ts.isPropertyAssignment(p) && propName(p) === 'config' && ts.isObjectLiteralExpression(p.initializer)) {
        for (const c of p.initializer.properties) {
          if (ts.isPropertyAssignment(c) && propName(c) === 'scope' && ts.isStringLiteral(c.initializer))
            return c.initializer.text;
        }
      }
    }
    return undefined;
  };

  for (const file of files) {
    const text = fs.readFileSync(file, 'utf8');
    if (!/hide\s*:\s*true|\bhidden\b/.test(text)) continue;
    const sf = ts.createSourceFile(file, text, ts.ScriptTarget.Latest, true, ts.ScriptKind.TS);
    const visit = (node) => {
      if (ts.isCallExpression(node) && ts.isPropertyAccessExpression(node.expression)) {
        const name = node.expression.name.text;
        const base = node.expression.expression;
        if (methods.has(name) && ts.isIdentifier(base) && base.text === 'app' && node.arguments.length >= 2) {
          const a0 = node.arguments[0];
          if (ts.isStringLiteral(a0) || ts.isNoSubstitutionTemplateLiteral(a0)) {
            const rest = node.arguments.slice(1);
            if (rest.some(isHiddenArg)) {
              const pos = sf.getLineAndCharacterOfPosition(node.getStart(sf));
              const websocket = rest.some(isWebsocketArg);
              const scope = rest.map(scopeOf).find(Boolean);
              out.push({
                method: name === 'all' ? 'ALL' : name.toUpperCase(),
                path: a0.text,
                file: rel(file),
                line: pos.line + 1,
                kind: websocket ? 'websocket' : 'http',
                ...(scope ? { scope } : {}),
              });
            }
          }
        }
      }
      ts.forEachChild(node, visit);
    };
    visit(sf);
  }
  out.sort((a, b) => a.path.localeCompare(b.path) || a.method.localeCompare(b.method) || a.line - b.line);
  return out;
}

function buildRoutesInventory() {
  const openapi = JSON.parse(fs.readFileSync(path.join(root, 'contracts', 'openapi.json'), 'utf8'));
  const methodOrder = ['get', 'post', 'put', 'delete', 'patch', 'head', 'options'];
  const operations = [];
  let operationIdMissing = 0;
  let operationIdDup = 0;
  const seenOpId = new Set();
  for (const [p, item] of Object.entries(openapi.paths)) {
    for (const m of Object.keys(item)) {
      if (!methodOrder.includes(m)) continue;
      const op = item[m] || {};
      if (!op.operationId) operationIdMissing++;
      else if (seenOpId.has(op.operationId)) operationIdDup++;
      else seenOpId.add(op.operationId);
      operations.push({
        method: m.toUpperCase(),
        path: p,
        operationId: op.operationId || null,
        tags: op.tags || [],
      });
    }
  }
  operations.sort((a, b) => a.path.localeCompare(b.path) || a.method.localeCompare(b.method));

  const hidden = scanHiddenRoutes();
  const hiddenPaths = [...new Set(hidden.map((h) => h.path))].sort();
  const hiddenHttp = hidden.filter((h) => h.kind === 'http');
  const hiddenWs = hidden.filter((h) => h.kind === 'websocket');
  const visiblePaths = new Set(Object.keys(openapi.paths));
  const overlap = hiddenPaths.filter((p) => visiblePaths.has(p));

  return {
    version: appVersion,
    generatedAt: new Date().toISOString(),
    counts: {
      openapiPaths: Object.keys(openapi.paths).length,
      openapiOperations: operations.length,
      openapiSchemas: Object.keys(openapi.components.schemas).length,
      operationIdMissing,
      operationIdDuplicated: operationIdDup,
      hiddenDefinitions: hidden.length,
      hiddenPaths: hiddenPaths.length,
      hiddenHttpDefinitions: hiddenHttp.length,
      hiddenHttpPaths: new Set(hiddenHttp.map((h) => h.path)).size,
      hiddenWebsocketDefinitions: hiddenWs.length,
      hiddenPathsOverlappingOpenapi: overlap.length,
      runtimeRouteDefinitionsTotal: operations.length + hidden.length,
    },
    methods: operations.reduce((acc, o) => {
      const k = o.method.toLowerCase();
      acc[k] = (acc[k] || 0) + 1;
      return acc;
    }, {}),
    openapi: operations,
    hidden,
    hiddenPaths,
    staticFallback: {
      note: '非 /api 的未匹配路径：GET/HEAD 走静态托管（apps/colanas_os/build/web，预压 br/gz、SPA 回退 index.html no-store）；其余方法 404 notFound；/api/** 未匹配先走鉴权（无 token 401）',
      routes: ['GET / (static web)', 'GET /<asset> (static web, precompressed br/gz)', 'GET /<spa-path> (index.html, no-store)'],
    },
  };
}

// ---------------------------------------------------------------------------
// 4. env_vars
// ---------------------------------------------------------------------------
function scanEnvVars() {
  const re = /process\.env\.([A-Z0-9_]+)/g;
  const set = new Set();
  for (const dir of ['kernel', 'src', 'sidecars', 'electron']) {
    const abs = path.join(root, dir);
    if (!fs.existsSync(abs)) continue;
    for (const f of walk(abs)) {
      if (!/\.(ts|js)$/.test(f)) continue;
      const s = fs.readFileSync(f, 'utf8');
      let m;
      while ((m = re.exec(s))) set.add(m[1]);
    }
  }
  return [...set].sort();
}

// ---------------------------------------------------------------------------
// main
// ---------------------------------------------------------------------------
function main() {
  fs.mkdirSync(path.join(parityDir, 'golden'), { recursive: true });
  const { dbPath } = resolveTemplateDb();
  console.log('[parity] 使用干净库：' + dbPath);

  // 1) openapi 原样副本
  const openapiSrc = path.join(root, 'contracts', 'openapi.json');
  fs.copyFileSync(openapiSrc, path.join(parityDir, `openapi.v${appVersion}.json`));

  // 2) schema + migrations
  const { sql, migrations, stats } = dumpSchema(dbPath);

  // 回放校验：把快照灌进一个内存库，逐项对比 sqlite_master 对象集合
  {
    const { DatabaseSync } = require('node:sqlite');
    const mem = new DatabaseSync(':memory:');
    try {
      mem.exec(sql);
      const a = mem
        .prepare("select type, name from sqlite_master where sql is not null and name not like 'sqlite_%'")
        .all()
        .map((r) => `${r.type}:${r.name}`)
        .sort();
      const src = new DatabaseSync(dbPath, { readOnly: true });
      const b = src
        .prepare("select type, name from sqlite_master where sql is not null and name not like 'sqlite_%'")
        .all()
        .map((r) => `${r.type}:${r.name}`)
        .sort();
      src.close();
      const missing = b.filter((x) => !a.includes(x));
      const extra = a.filter((x) => !b.includes(x));
      if (missing.length || extra.length) {
        throw new Error(`schema 快照回放不一致 missing=${missing.slice(0, 5)} extra=${extra.slice(0, 5)}`);
      }
    } finally {
      mem.close();
    }
  }
  fs.writeFileSync(path.join(parityDir, 'schema_v143.sql'), sql);
  fs.writeFileSync(path.join(parityDir, 'migrations_v143.txt'), migrations.join('\n') + '\n');

  // 3) env vars / task types
  const envs = scanEnvVars();
  fs.writeFileSync(path.join(parityDir, 'env_vars.txt'), envs.join('\n') + '\n');

  // 任务类型在源码中出现性校验（20 个必须全部命中）
  const sourceAll = ['src', 'kernel', 'sidecars']
    .flatMap((d) => (fs.existsSync(path.join(root, d)) ? walk(path.join(root, d)) : []))
    .filter((f) => /\.(ts|js)$/.test(f))
    .map((f) => fs.readFileSync(f, 'utf8'))
    .join('\n');
  const missingTasks = TASK_TYPES.filter((t) => !sourceAll.includes(t));
  if (missingTasks.length) {
    console.warn('[parity] 警告：任务类型未在源码中出现：' + missingTasks.join(', '));
  }
  fs.writeFileSync(path.join(parityDir, 'task_types.txt'), TASK_TYPES.join('\n') + '\n');

  // 4) routes inventory
  const inv = buildRoutesInventory();
  fs.writeFileSync(path.join(parityDir, 'routes_inventory.json'), JSON.stringify(inv, null, 2) + '\n');

  // 5) golden manifest（只建一次）
  const goldenManifest = path.join(parityDir, 'golden', 'manifest.json');
  if (!fs.existsSync(goldenManifest)) {
    fs.writeFileSync(
      goldenManifest,
      JSON.stringify(
        {
          note: 'AI/媒体 golden 样本不入 git；样本本体放本机 .devdata/golden/（相对路径、sha256、env 快照）。无样本机器标 SKIP。P4-T3 前采集 ≥200 张真实照片。',
          samples: [],
        },
        null,
        2,
      ) + '\n',
    );
  }

  // 6) SHA256SUMS
  const files = [
    `openapi.v${appVersion}.json`,
    'schema_v143.sql',
    'migrations_v143.txt',
    'env_vars.txt',
    'task_types.txt',
    'routes_inventory.json',
    'golden/manifest.json',
  ].sort();
  const sums = files.map((f) => `${sha256File(path.join(parityDir, f))}  ${f}`).join('\n') + '\n';
  fs.writeFileSync(SHA256_PATH, sums);

  console.log('[parity] 冻结完成：');
  console.log(
    `  openapi      paths=${inv.counts.openapiPaths} ops=${inv.counts.openapiOperations} schemas=${inv.counts.openapiSchemas} opIdMissing=${inv.counts.operationIdMissing} opIdDup=${inv.counts.operationIdDuplicated}`,
  );
  console.log(
    `  routes       visible=${inv.counts.openapiOperations} hiddenDefs=${inv.counts.hiddenDefinitions} hiddenPaths=${inv.counts.hiddenPaths} (httpDefs=${inv.counts.hiddenHttpDefinitions} httpPaths=${inv.counts.hiddenHttpPaths} ws=${inv.counts.hiddenWebsocketDefinitions}) overlap=${inv.counts.hiddenPathsOverlappingOpenapi}`,
  );
  console.log(
    `  schema       tables=${stats.tables} (virtual=${stats.virtualTables}) indexes=${stats.indexes} views=${stats.views} triggers=${stats.triggers} migrations=${stats.migrations}`,
  );
  console.log(`  env_vars     ${envs.length}  task_types ${TASK_TYPES.length}`);
  console.log(`  sha256       ${files.length} files -> ${rel(SHA256_PATH)}`);
}

try {
  main();
} catch (e) {
  console.error('[parity] FATAL:', e && e.stack ? e.stack : e);
  process.exit(1);
}