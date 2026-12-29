#!/usr/bin/env node
'use strict';

/**
 * colanas AI 接入安装器（替代 MCP 配置）。
 *
 *   - 把 SKILL.md 写到检测到的 AI 工具技能目录（<skills>/colanas/SKILL.md）
 *   - 生成 %LOCALAPPDATA%/ColaNasOs/bin/colanas.cmd，并加入当前用户 PATH（HKCU，无需管理员）
 *   - 记录安装清单 ai-tools.json；CLI 版本升级后下一次调用自动刷新过期 SKILL.md
 *
 * 用法：
 *   node tool/cli/ai_install.js                 安装到所有检测到的 AI 工具
 *   node tool/cli/ai_install.js --status        查看状态（JSON）
 *   node tool/cli/ai_install.js --json          安装并输出 JSON（默认就是 JSON）
 */

const fs = require('node:fs');
const os = require('node:os');
const path = require('node:path');
const { spawnSync } = require('node:child_process');
const state = require('./state');

const CLI_VERSION = '1.0.0';
const HOME = os.homedir();

const TOOL_CANDIDATES = [
  {
    id: 'doubao',
    name: '豆包工作',
    bases: [path.join(HOME, 'DoubaoWork')],
    skillsDirs: [path.join(HOME, 'DoubaoWork', 'skills')],
  },
  {
    id: 'trae-cn',
    name: 'Trae CN',
    bases: [path.join(HOME, '.trae-cn'), path.join(process.env.APPDATA || '', 'Trae CN')],
    skillsDirs: [path.join(HOME, '.trae-cn', 'skills')],
  },
  {
    id: 'trae',
    name: 'Trae',
    bases: [path.join(HOME, '.trae'), path.join(HOME, '.trae-aicc')],
    skillsDirs: [path.join(HOME, '.trae', 'skills'), path.join(HOME, '.trae-aicc', 'skills')],
  },
  {
    id: 'codex',
    name: 'Codex',
    bases: [path.join(HOME, '.codex')],
    skillsDirs: [path.join(HOME, '.codex', 'skills')],
  },
  {
    id: 'claude',
    name: 'Claude Code',
    bases: [path.join(HOME, '.claude')],
    skillsDirs: [path.join(HOME, '.claude', 'skills')],
  },
  {
    id: 'cursor',
    name: 'Cursor',
    bases: [path.join(HOME, '.cursor')],
    skillsDirs: [path.join(HOME, '.cursor', 'skills')],
  },
  {
    id: 'workbuddy',
    name: 'WorkBuddy',
    bases: [path.join(HOME, '.workbuddy')],
    skillsDirs: [path.join(HOME, '.workbuddy', 'skills')],
  },
];

function exists(p) {
  try {
    return Boolean(p) && fs.existsSync(p);
  } catch {
    return false;
  }
}

function binDir() {
  const local = process.env.LOCALAPPDATA || path.join(HOME, 'AppData', 'Local');
  return path.join(local, 'ColaNasOs', 'bin');
}

function launcherPath() {
  return path.join(binDir(), process.platform === 'win32' ? 'colanas.cmd' : 'colanas');
}

function skillTemplate() {
  const tpl = fs.readFileSync(path.join(__dirname, 'SKILL.md'), 'utf8');
  return tpl.replace(/\{\{VERSION\}\}/g, CLI_VERSION);
}

function versionOfSkill(file) {
  try {
    const text = fs.readFileSync(file, 'utf8');
    const m = /colanas-cli-version:\s*([^\s>]+)/.exec(text);
    return m ? m[1] : null;
  } catch {
    return null;
  }
}

function detectTools() {
  const out = [];
  for (const t of TOOL_CANDIDATES) {
    const detected = t.bases.some((b) => exists(b));
    const skillDir = t.skillsDirs.find((d) => exists(d)) || (detected ? t.skillsDirs[0] : '');
    const skillPath = skillDir ? path.join(skillDir, 'colanas', 'SKILL.md') : '';
    let st = 'tool_missing';
    if (detected) {
      if (!exists(skillPath)) st = 'missing';
      else st = versionOfSkill(skillPath) === CLI_VERSION ? 'installed' : 'outdated';
    }
    out.push({
      id: t.id,
      name: t.name,
      detected,
      skillsDir: skillDir,
      skillPath,
      state: st,
      foundVersion: st === 'installed' || st === 'outdated' ? versionOfSkill(skillPath) : null,
    });
  }
  return out;
}

function readUserPath() {
  if (process.platform !== 'win32') return { value: process.env.PATH || '', source: 'env' };
  const r = spawnSync(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-Command', "[Environment]::GetEnvironmentVariable('Path','User')"],
    { encoding: 'utf8', windowsHide: true },
  );
  if (r.status === 0) return { value: (r.stdout || '').trim(), source: 'registry' };
  return { value: process.env.PATH || '', source: 'env' };
}

function writeUserPath(value) {
  if (process.platform !== 'win32') return false;
  const esc = String(value).replace(/'/g, "''");
  const r = spawnSync(
    'powershell.exe',
    ['-NoProfile', '-NonInteractive', '-Command', `[Environment]::SetEnvironmentVariable('Path','${esc}','User')`],
    { encoding: 'utf8', windowsHide: true },
  );
  return r.status === 0;
}

function pathHas(dir) {
  const { value } = readUserPath();
  const procPath = process.env.PATH || '';
  const norm = (s) => s.replace(/\\+$/, '').toLowerCase();
  const want = norm(dir);
  return `${value};${procPath}`
    .split(';')
    .map(norm)
    .filter(Boolean)
    .includes(want);
}

function launcherStatus() {
  const lp = launcherPath();
  return {
    path: lp,
    exists: exists(lp),
    inPath: pathHas(binDir()),
    binDir: binDir(),
  };
}

function status() {
  const cleaned = state.cleanStaleInstances();
  void cleaned;
  const tools = detectTools();
  return {
    ok: true,
    cliVersion: CLI_VERSION,
    tools,
    summary: {
      installed: tools.filter((t) => t.state === 'installed').map((t) => t.id),
      outdated: tools.filter((t) => t.state === 'outdated').map((t) => t.id),
      missing: tools.filter((t) => t.state === 'missing').map((t) => t.id),
      toolMissing: tools.filter((t) => t.state === 'tool_missing').map((t) => t.id),
    },
    launcher: launcherStatus(),
    manifestPath: state.SKILL_MANIFEST_PATH(),
  };
}

function runtimeForLauncher() {
  const name = path.basename(process.execPath).toLowerCase();
  if (name.startsWith('node')) {
    return { kind: 'node', exe: process.execPath };
  }
  // 内核里被拉起（ColaNasOs.exe / electron.exe）：写进 launcher 作为没有系统 node 时的兜底
  return { kind: 'electron', exe: process.execPath };
}

function writeLauncher() {
  const lp = launcherPath();
  fs.mkdirSync(path.dirname(lp), { recursive: true });
  const script = path.join(__dirname, 'colanas_cli.js');
  const rt = runtimeForLauncher();
  const electronCandidates = [
    rt.kind === 'electron' ? rt.exe : '',
    path.join(__dirname, '..', '..', 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron'),
  ].filter(Boolean);
  const electronExe = electronCandidates.find((p) => exists(p)) || electronCandidates[0];
  if (process.platform === 'win32') {
    const lines = [
      '@echo off',
      'setlocal',
      `set "COLANAS_CLI_SCRIPT=${script}"`,
      'where node >nul 2>nul',
      'if errorlevel 1 goto :electron',
      'node "%COLANAS_CLI_SCRIPT%" %*',
      'exit /b %ERRORLEVEL%',
      ':electron',
      'set "ELECTRON_RUN_AS_NODE=1"',
      `"${electronExe}" "%COLANAS_CLI_SCRIPT%" %*`,
      'exit /b %ERRORLEVEL%',
      '',
    ];
    fs.writeFileSync(lp, lines.join('\r\n'), 'utf8');
  } else {
    const sh = [
      '#!/bin/sh',
      `exec node "${script}" "$@"`,
      '',
    ].join('\n');
    fs.writeFileSync(lp, sh, 'utf8');
    try {
      fs.chmodSync(lp, 0o755);
    } catch {
      /* ignore */
    }
  }
  return lp;
}

function ensurePath() {
  if (process.env.COLANAS_CLI_NO_PATH === '1') return { unchanged: true, pathUpdated: false, skipped: true };
  const dir = binDir();
  if (pathHas(dir)) return { unchanged: true, pathUpdated: false };
  const { value, source } = readUserPath();
  const parts = value.split(';').map((s) => s.trim()).filter(Boolean);
  if (!parts.map((s) => s.replace(/\\+$/, '').toLowerCase()).includes(dir.replace(/\\+$/, '').toLowerCase())) {
    parts.push(dir);
  }
  const ok = writeUserPath(parts.join(';'));
  return { unchanged: false, pathUpdated: ok, source };
}

function writeSkillFor(tool, template) {
  if (!tool.detected || !tool.skillPath) return false;
  fs.mkdirSync(path.dirname(tool.skillPath), { recursive: true });
  fs.writeFileSync(tool.skillPath, template, 'utf8');
  return true;
}

function install(opts = {}) {
  const template = skillTemplate();
  const only = Array.isArray(opts.tools) && opts.tools.length ? new Set(opts.tools.map(String)) : null;
  const tools = detectTools();
  const installed = [];
  const skipped = [];
  for (const tool of tools) {
    if (only && !only.has(tool.id)) continue;
    if (!tool.detected) {
      skipped.push({ id: tool.id, reason: 'tool_missing' });
      continue;
    }
    writeSkillFor(tool, template);
    installed.push({ id: tool.id, name: tool.name, skillPath: tool.skillPath });
  }
  const lp = writeLauncher();
  const p = ensurePath();
  const manifest = {
    cliVersion: CLI_VERSION,
    updatedAt: new Date().toISOString(),
    launcher: lp,
    installed: detectTools()
      .filter((t) => t.detected && t.skillPath && exists(t.skillPath))
      .map((t) => ({ id: t.id, skillPath: t.skillPath })),
  };
  state.writeSkillManifest(manifest);
  const st = status();
  return {
    ok: true,
    installed: installed.map((x) => x.id),
    skipped,
    launcher: st.launcher,
    launcherWritten: lp,
    pathUpdated: Boolean(p.pathUpdated),
    pathUnchanged: Boolean(p.unchanged),
    cliVersion: CLI_VERSION,
    tools: st.tools,
    summary: st.summary,
    manifestPath: st.manifestPath,
    hint: '重新打开或新开 AI 工具会话后，直接说「用 colanas 看下 ColaNasOs」即可；旧 MCP 连接器可以删除。',
  };
}

/** 版本升级后自动刷新过期技能（只处理安装清单里登记过的路径，不做全盘探测） */
function refreshStaleQuiet() {
  const manifest = state.readSkillManifest();
  if (!manifest) return false;
  if (manifest.cliVersion === CLI_VERSION) return false;
  const template = skillTemplate();
  let changed = 0;
  for (const item of manifest.installed || []) {
    if (!item || !item.skillPath) continue;
    try {
      if (!exists(item.skillPath) || versionOfSkill(item.skillPath) !== CLI_VERSION) {
        fs.mkdirSync(path.dirname(item.skillPath), { recursive: true });
        fs.writeFileSync(item.skillPath, template, 'utf8');
        changed += 1;
      }
    } catch {
      /* ignore */
    }
  }
  try {
    state.writeSkillManifest({ ...manifest, cliVersion: CLI_VERSION, updatedAt: new Date().toISOString() });
  } catch {
    /* ignore */
  }
  return changed > 0;
}

module.exports = { CLI_VERSION, detectTools, status, install, refreshStaleQuiet, launcherPath, binDir, skillTemplate };

if (require.main === module) {
  const argv = process.argv.slice(2);
  if (argv.includes('--status')) {
    process.stdout.write(JSON.stringify(status()) + '\n');
  } else {
    process.stdout.write(JSON.stringify(install()) + '\n');
  }
}