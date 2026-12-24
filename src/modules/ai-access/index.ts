import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import { execFile } from 'node:child_process';
import { promisify } from 'node:util';
import { Type } from '@sinclair/typebox';
import { secured } from '../../../kernel/route';
import { Err } from '../../../kernel/errors';
import type { ServerModule } from '../../../kernel/types';
import type { FastifyInstance, FastifyReply, FastifyRequest } from 'fastify';

/**
 * AI 接入（colanas CLI）：
 *   GET  /api/v1/ai-access/status   检测 AI 工具技能目录 / launcher / 用户 PATH / CLI 连接配置
 *   POST /api/v1/ai-access/install  设置页「一键接入」：写入连接配置 + 安装 SKILL.md + 生成 colanas.cmd + 加 PATH
 *
 * 安装动作在**运行内核的这台电脑**上执行，仅管理员（scope `*`）可调用；
 * 只调用安装包/仓库里固定的 tool/cli/ai_install.js，不接受任何路径或命令参数。
 */

const run = promisify(execFile);
const TAG = ['system'];

const AiToolState = Type.Object({
  id: Type.String(),
  name: Type.String(),
  detected: Type.Boolean(),
  state: Type.String(),
  skillPath: Type.String(),
  skillsDir: Type.String(),
  foundVersion: Type.Union([Type.String(), Type.Null()]),
});

const AiSummary = Type.Object({
  installed: Type.Array(Type.String()),
  outdated: Type.Array(Type.String()),
  missing: Type.Array(Type.String()),
  toolMissing: Type.Array(Type.String()),
});

const AiLauncher = Type.Object({
  path: Type.String(),
  exists: Type.Boolean(),
  inPath: Type.Boolean(),
  binDir: Type.String(),
});

const AiAccessStatus = Type.Object({
  ok: Type.Boolean(),
  cliVersion: Type.String(),
  cliScript: Type.String(),
  connected: Type.Boolean(),
  baseUrl: Type.String(),
  tokenConfigured: Type.Boolean(),
  configPath: Type.String(),
  tools: Type.Array(AiToolState),
  summary: AiSummary,
  launcher: AiLauncher,
  manifestPath: Type.String(),
  platform: Type.String(),
  node: Type.String(),
});

const AiAccessInstallBody = Type.Object({
  token: Type.Optional(Type.String()),
  baseUrl: Type.Optional(Type.String()),
});

const AiAccessInstallResponse = Type.Object({
  ok: Type.Boolean(),
  configSaved: Type.Boolean(),
  configPath: Type.String(),
  installed: Type.Array(Type.String()),
  skipped: Type.Array(Type.Record(Type.String(), Type.Unknown())),
  launcher: AiLauncher,
  launcherWritten: Type.String(),
  pathUpdated: Type.Boolean(),
  pathUnchanged: Type.Boolean(),
  cliVersion: Type.String(),
  tools: Type.Array(AiToolState),
  summary: AiSummary,
  manifestPath: Type.String(),
  hint: Type.String(),
  connected: Type.Boolean(),
  baseUrl: Type.String(),
  tokenConfigured: Type.Boolean(),
});

const ErrorResponse = Type.Object({
  error: Type.String(),
  message: Type.Optional(Type.String()),
});

function cliDirCandidates(): string[] {
  const res = (process as unknown as { resourcesPath?: string }).resourcesPath;
  const out: string[] = [];
  if (res) out.push(path.join(res, 'cli'));
  out.push(path.join(__dirname, '..', '..', '..', '..', 'tool', 'cli'));
  out.push(path.join(process.cwd(), 'tool', 'cli'));
  return out;
}

function resolveCliDir(): string {
  const hit = cliDirCandidates().find((d) => fs.existsSync(path.join(d, 'colanas_cli.js')));
  if (!hit) throw new Error('找不到 colanas CLI（tool/cli/colanas_cli.js，安装包可能不完整）');
  return hit;
}

function cliConfigDir(): string {
  if (process.env.COLANAS_CLI_HOME) return path.resolve(process.env.COLANAS_CLI_HOME);
  const local = process.env.LOCALAPPDATA || path.join(os.homedir(), 'AppData', 'Local');
  return path.join(local, 'ColaNasOs', 'cli');
}

function readCliConfig(): { path: string; baseUrl: string; tokenConfigured: boolean } {
  const p = path.join(cliConfigDir(), 'config.json');
  try {
    const raw = JSON.parse(fs.readFileSync(p, 'utf8')) as { baseUrl?: string; token?: string };
    return {
      path: p,
      baseUrl: String(raw.baseUrl || ''),
      tokenConfigured: Boolean(raw.token),
    };
  } catch {
    return { path: p, baseUrl: '', tokenConfigured: false };
  }
}

function writeCliConfig(baseUrl: string, token: string): { path: string; saved: boolean } {
  const p = path.join(cliConfigDir(), 'config.json');
  const cur = readCliConfig();
  const nextBase = String(baseUrl || cur.baseUrl || 'http://127.0.0.1:7788').replace(/\/+$/, '');
  const nextToken = String(token || (cur.tokenConfigured ? '<unchanged>' : ''));
  if (!token && !cur.tokenConfigured) return { path: p, saved: false };
  fs.mkdirSync(path.dirname(p), { recursive: true });
  let existingToken = '';
  if (!token) {
    try {
      existingToken = String((JSON.parse(fs.readFileSync(p, 'utf8')) as { token?: string }).token || '');
    } catch {
      /* ignore */
    }
  }
  const out = {
    baseUrl: nextBase,
    token: token || existingToken || nextToken,
    savedAt: new Date().toISOString(),
  };
  const tmp = `${p}.${process.pid}.tmp`;
  fs.writeFileSync(tmp, JSON.stringify(out, null, 2) + '\n', 'utf8');
  fs.renameSync(tmp, p);
  return { path: p, saved: true };
}

async function runAiInstall(args: string[], timeoutMs: number): Promise<Record<string, unknown>> {
  const cliDir = resolveCliDir();
  const script = path.join(cliDir, 'ai_install.js');
  const env: NodeJS.ProcessEnv = { ...process.env };
  // 内核运行在 Electron 进程中：同一 exe 以 Node 模式跑脚本（纯 node 调试时也兼容）
  if (process.versions.electron) env.ELECTRON_RUN_AS_NODE = '1';
  const { stdout } = await run(process.execPath, [script, ...args], {
    env,
    timeout: timeoutMs,
    maxBuffer: 2 * 1024 * 1024,
    windowsHide: true,
  });
  const line = String(stdout || '')
    .trim()
    .split(/\r?\n/)
    .filter(Boolean)
    .pop();
  if (!line) throw new Error('ai_install.js 没有输出');
  return JSON.parse(line) as Record<string, unknown>;
}

/** 状态检测每次要拉起 ai_install.js 子进程（约 1.5s）并读配置；设置页会反复轮询，缓存 30 秒。一键接入后立即失效。 */
const AI_ACCESS_STATUS_TTL_MS = 30_000;
let aiAccessStatusMemo: { at: number; data: Record<string, unknown> } | null = null;

export async function registerAiAccess(app: FastifyInstance, _k?: unknown): Promise<void> {
  app.get(
    '/api/v1/ai-access/status',
    secured('system:read', {
      schema: {
        operationId: 'aiAccessStatus',
        tags: TAG,
        summary: 'AI 接入状态：AI 工具技能 / launcher / PATH / CLI 连接配置',
        response: { 200: AiAccessStatus, 500: ErrorResponse },
      },
    }),
    async (_req: FastifyRequest) => {
      if (aiAccessStatusMemo && Date.now() - aiAccessStatusMemo.at < AI_ACCESS_STATUS_TTL_MS) {
        return aiAccessStatusMemo.data;
      }
      const cliDir = resolveCliDir();
      const st = await runAiInstall(['--status'], 15_000);
      const cfg = readCliConfig();
      const data = {
        ...(st as Record<string, unknown>),
        cliScript: path.join(cliDir, 'colanas_cli.js'),
        connected: cfg.tokenConfigured,
        baseUrl: cfg.baseUrl || 'http://127.0.0.1:7788',
        tokenConfigured: cfg.tokenConfigured,
        configPath: cfg.path,
        platform: process.platform,
        node: process.version,
      };
      aiAccessStatusMemo = { at: Date.now(), data };
      return data;
    },
  );

  app.post(
    '/api/v1/ai-access/install',
    secured('system:write', {
      schema: {
        operationId: 'aiAccessInstall',
        tags: TAG,
        summary: '一键接入：保存 CLI 连接配置 + 给检测到的 AI 工具安装 SKILL.md + 生成 colanas.cmd 并加入用户 PATH',
        body: AiAccessInstallBody,
        response: { 200: AiAccessInstallResponse, 403: ErrorResponse, 500: ErrorResponse },
      },
    }),
    async (req: FastifyRequest, reply: FastifyReply) => {
      const scopes = Array.isArray((req as any).user?.scopes) ? ((req as any).user.scopes as string[]) : [];
      if (!scopes.includes('*')) {
        return reply.code(403).send({ error: Err.forbidden, message: '需要管理员权限（*）才能一键接入' });
      }
      const body = (req.body || {}) as { token?: string; baseUrl?: string };
      const token = String(body.token || '').trim();
      const requestedUrl = String(body.baseUrl || '').trim();
      const host = String(req.headers.host || '127.0.0.1:7788');
      const fallbackUrl = `http://${host}`;
      const cfgPath = writeCliConfig(requestedUrl || fallbackUrl, token);
      const inst = await runAiInstall([], 30_000);
      aiAccessStatusMemo = null;
      const cfg = readCliConfig();
      return {
        ...(inst as Record<string, unknown>),
        configSaved: cfgPath.saved,
        configPath: cfgPath.path,
        connected: cfg.tokenConfigured,
        baseUrl: cfg.baseUrl || fallbackUrl,
        tokenConfigured: cfg.tokenConfigured,
      };
    },
  );
}

export const aiAccess: ServerModule = {
  id: 'ai-access',
  prefix: '/api/v1/ai-access',
  permissions: [],
  migrations: [],
  async register(app, k) {
    await registerAiAccess(app, k);
  },
};