import { app, BrowserWindow, dialog, ipcMain } from 'electron';
import fs from 'node:fs';
import fsp from 'node:fs/promises';
import path from 'node:path';
import os from 'node:os';
import crypto from 'node:crypto';

/**
 * 同步的本地文件能力（主进程侧）。
 *
 * 渲染进程是 Flutter Web 产物，拿不到 `dart:io`，所以本地目录的
 * 扫描 / 分块读 / 下载落盘 / 删除全部转到这里执行，结果以 JSON 回传。
 * 协议刻意保持「一个入口 + 字符串 JSON」：Dart 侧只写一次 js_interop 调用，
 * 不做结构化对象映射，出错面最小。
 */
interface ScanEntry {
  path: string;
  size: number;
  mtimeMs: number;
}

interface DownloadJob {
  received: number;
  total: number;
  done: boolean;
  cancelled: boolean;
  error?: string;
}

const jobs = new Map<string, DownloadJob>();

/**
 * 托盘状态上报（`{op:'trayState'}`）：Dart 侧把「本机任务数」
 * 交给主进程，主进程据此重画托盘菜单。用注入回调而不是直接 import main.ts，
 * 避免 main ⇄ bridge 互相 import 的循环。
 */
let trayStateHandler: ((state: { taskCount: number }) => void) | null = null;

export function onTrayState(
  handler: (state: { taskCount: number }) => void,
): void {
  trayStateHandler = handler;
}

export function registerSyncBridge(): void {
  ipcMain.handle('colanas:sync', async (_event, raw: unknown) => {
    try {
      const req = JSON.parse(String(raw ?? '{}')) as Record<string, unknown>;
      const data = await handle(req);
      return JSON.stringify({ ok: true, data });
    } catch (err) {
      return JSON.stringify({ ok: false, error: String((err as Error)?.message ?? err) });
    }
  });
}

async function handle(req: Record<string, unknown>): Promise<unknown> {
  switch (String(req.op ?? '')) {
    case 'device':
      return deviceInfo();
    case 'pickDirectory':
      return pickDirectory();
    case 'home':
      return { path: toPosix(os.homedir()) };
    case 'roots':
      return roots();
    case 'listFolders':
      return listFolders(String(req.abs ?? ''));
    case 'mkdir':
      return mkdir(String(req.parent ?? ''), String(req.name ?? ''));
    case 'rename':
      return rename(String(req.abs ?? ''), String(req.name ?? ''));
    case 'scan':
      return scan(String(req.root ?? ''), Number(req.limit ?? 0));
    case 'listDirs':
      return listDirs(String(req.root ?? ''), Number(req.limit ?? 500));
    case 'sizeOf':
      return sizeOf(String(req.path ?? ''));
    case 'readChunk':
      return readChunk(String(req.path ?? ''), Number(req.start ?? 0), Number(req.end ?? 0));
    case 'exists':
      return { exists: await exists(String(req.path ?? '')) };
    case 'deleteLocal':
      return deleteLocal(String(req.path ?? ''));
    case 'download':
      return startDownload(req);
    case 'progress':
      return progressOf(String(req.jobId ?? ''));
    case 'cancel':
      return cancelJob(String(req.jobId ?? ''));
    case 'trayState':
      trayStateHandler?.({
        taskCount: Number(req.taskCount ?? 0),
      });
      return {};
    default:
      throw new Error(`unknown sync op: ${String(req.op)}`);
  }
}

/** 机器级设备标识：同一台机器上主客户端与同步端解析出同一个值 */
function deviceInfo(): { id: string; name: string } {
  const file = path.join(app.getPath('userData'), 'sync-device-id');
  let id = '';
  try {
    id = fs.readFileSync(file, 'utf-8').trim();
  } catch {
    /* 首次运行 */
  }
  const name = os.hostname() || 'windows';
  if (!id) {
    id = crypto.createHash('sha1').update(`${name}-${os.userInfo().username}`).digest('hex').slice(0, 16);
    try {
      fs.writeFileSync(file, id, 'utf-8');
    } catch {
      /* 写不了就每次现算，不影响同步 */
    }
  }
  return { id, name };
}

async function pickDirectory(): Promise<{ path: string | null }> {
  const win = BrowserWindow.getFocusedWindow() ?? BrowserWindow.getAllWindows()[0];
  const options = { properties: ['openDirectory', 'createDirectory'] as const };
  const res = win
    ? await dialog.showOpenDialog(win, { properties: ['openDirectory', 'createDirectory'] })
    : await dialog.showOpenDialog({ properties: [...options.properties] });
  if (res.canceled || res.filePaths.length === 0) return { path: null };
  return { path: res.filePaths[0] };
}

/** Windows 反斜杠路径转成前端好用的 POSIX 风格（`D:\\a` → `D:/a`） */
function toPosix(abs: string): string {
  return abs.split(path.sep).join('/');
}

/** 目录名只允许单段（与服务端 assertPlainName 同口径） */
function validName(name: string): boolean {
  const v = name.trim();
  if (!v || v === '.' || v === '..') return false;
  if (/[/\\]/.test(v)) return false;
  return v.length <= 255;
}

/**
 * 本机可浏览的根：盘符 + 主目录。
 *
 * 与内置目录弹窗（`sync_local_dir_picker.dart`）配套 —— 本地选目录不再弹系统
 * 对话框，改成和远端完全一样的逐层浏览，所以这里要把「我的电脑」这一层喂出来。
 */
function roots(): { roots: Array<{ path: string; label: string; kind: string }> } {
  const out: Array<{ path: string; label: string; kind: string }> = [];
  if (process.platform === 'win32') {
    // A/B 跳过：没装软驱的机器上探测会卡住
    for (let code = 67; code <= 90; code += 1) {
      const letter = String.fromCharCode(code);
      try {
        if (fs.existsSync(`${letter}:\\`)) out.push({ path: `${letter}:/`, label: `${letter}:`, kind: 'drive' });
      } catch {
        /* 未挂载 / 无权限 */
      }
    }
  } else {
    out.push({ path: '/', label: '/', kind: 'drive' });
  }
  const home = toPosix(os.homedir());
  if (home) {
    out.push({ path: home, label: path.basename(home) || home, kind: 'home' });
  }
  return { roots: out };
}

/** 列一层子目录（绝对路径进，目录名出） */
async function listFolders(abs: string): Promise<{
  folders: Array<{ name: string; path: string }>;
  errorCode?: string;
  error?: string;
}> {
  const target = path.resolve(abs || os.homedir());
  let items: fs.Dirent[];
  try {
    items = await fsp.readdir(target, { withFileTypes: true });
  } catch (err) {
    return { folders: [], errorCode: 'denied', error: String((err as Error)?.message ?? err) };
  }
  const folders = items
    .filter((it) => it.isDirectory() && !it.isSymbolicLink())
    .map((it) => ({ name: it.name, path: it.name }))
    .sort((a, b) => a.name.toLowerCase().localeCompare(b.name.toLowerCase()));
  return { folders };
}

/** 新建目录；同名已存在回 `nameExists`（弹窗翻成人话） */
async function mkdir(
  parent: string,
  name: string,
): Promise<{ path?: string; errorCode?: string; error?: string }> {
  if (!validName(name)) return { errorCode: 'nameInvalid' };
  const target = path.join(path.resolve(parent || os.homedir()), name.trim());
  if (await exists(target)) return { errorCode: 'nameExists' };
  try {
    await fsp.mkdir(target);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    return {
      errorCode: code === 'EEXIST' ? 'nameExists' : 'other',
      error: String((err as Error)?.message ?? err),
    };
  }
  return { path: toPosix(target) };
}

/** 同目录改名 */
async function rename(
  abs: string,
  name: string,
): Promise<{ path?: string; errorCode?: string; error?: string }> {
  if (!validName(name)) return { errorCode: 'nameInvalid' };
  const src = path.resolve(abs || '');
  if (!(await exists(src))) return { errorCode: 'notFound' };
  const target = path.join(path.dirname(src), name.trim());
  if (target === src) return { path: toPosix(src) };
  if (await exists(target)) return { errorCode: 'nameExists' };
  try {
    await fsp.rename(src, target);
  } catch (err) {
    const code = (err as NodeJS.ErrnoException).code;
    return {
      errorCode: code === 'EEXIST' || code === 'ENOTEMPTY' ? 'nameExists' : 'other',
      error: String((err as Error)?.message ?? err),
    };
  }
  return { path: toPosix(target) };
}

/** 递归扫描（不跟随符号链接）；过滤规则在客户端做，这里只吐原始条目 */
async function scan(root: string, limit = 0): Promise<{ entries: ScanEntry[] }> {
  const rootAbs = path.resolve(root);
  const out: ScanEntry[] = [];
  const stack: string[] = [rootAbs];
  while (stack.length > 0) {
    const dir = stack.pop() as string;
    let items: fs.Dirent[];
    try {
      items = await fsp.readdir(dir, { withFileTypes: true });
    } catch {
      continue;
    }
    for (const it of items) {
      const abs = path.join(dir, it.name);
      if (it.isSymbolicLink()) continue;
      if (it.isDirectory()) {
        stack.push(abs);
        continue;
      }
      if (!it.isFile()) continue;
      try {
        const st = await fsp.stat(abs);
        if (st.size <= 0) continue;
        out.push({
          path: path.relative(rootAbs, abs).split(path.sep).join('/'),
          size: st.size,
          mtimeMs: Math.round(st.mtimeMs),
        });
      } catch {
        /* 单个文件读不到不中断整趟扫描 */
      }
      if (limit > 0 && out.length >= limit) return { entries: out };
    }
  }
  return { entries: out };
}

/** 列出**一层**子目录（过滤界面的目录树用）；相对路径就是目录名 */
async function listDirs(
  root: string,
  limit = 500,
): Promise<{ dirs: Array<{ name: string; path: string }> }> {
  const rootAbs = path.resolve(root);
  let items: fs.Dirent[];
  try {
    items = await fsp.readdir(rootAbs, { withFileTypes: true });
  } catch {
    return { dirs: [] };
  }
  const dirs = items
    .filter((it) => it.isDirectory() && !it.isSymbolicLink())
    .map((it) => ({ name: it.name, path: it.name }))
    .sort((a, b) => a.name.localeCompare(b.name))
    .slice(0, Math.max(1, limit));
  return { dirs };
}

async function sizeOf(file: string): Promise<{ size: number }> {
  const st = await fsp.stat(file);
  return { size: st.size };
}

async function readChunk(file: string, start: number, end: number): Promise<{ data: string }> {
  const fh = await fsp.open(file, 'r');
  try {
    const len = Math.max(0, Math.floor(end) - Math.floor(start));
    const buf = Buffer.alloc(len);
    const { bytesRead } = await fh.read(buf, 0, len, Math.floor(start));
    return { data: buf.subarray(0, bytesRead).toString('base64') };
  } finally {
    await fh.close();
  }
}

async function exists(target: string): Promise<boolean> {
  try {
    await fsp.access(target);
    return true;
  } catch {
    return false;
  }
}

async function deleteLocal(target: string): Promise<{ ok: true }> {
  await fsp.rm(target, { force: true, recursive: false });
  return { ok: true };
}

/**
 * 下载：立刻返回 jobId，由客户端轮询 `progress`。
 * 不在这里等整段下载，避免一个几 GB 的文件把 IPC 请求挂住。
 */
async function startDownload(req: Record<string, unknown>): Promise<{ jobId: string }> {
  const jobId = String(req.jobId ?? crypto.randomUUID());
  const localPath = String(req.localPath ?? '');
  const uri = String(req.uri ?? '');
  const mtimeMs = Number(req.mtimeMs ?? 0);
  if (!localPath || !uri) throw new Error('localPath / uri required');

  const job: DownloadJob = {
    received: 0,
    total: Number(req.total ?? 0) || 0,
    done: false,
    cancelled: false,
  };
  jobs.set(jobId, job);

  void (async () => {
    const tmp = `${localPath}.part`;
    try {
      await fsp.mkdir(path.dirname(localPath), { recursive: true });
      const headers = (req.headers as Record<string, string>) ?? {};
      const res = await fetch(uri, { headers });
      if (!res.ok || !res.body) throw new Error(`http ${res.status}`);
      const total = Number(res.headers.get('content-length') ?? 0);
      if (total > 0) job.total = total;

      const out = fs.createWriteStream(tmp);
      const reader = res.body.getReader();
      for (;;) {
        if (job.cancelled) {
          await reader.cancel().catch(() => undefined);
          throw new Error('cancelled');
        }
        const { done, value } = await reader.read();
        if (done) break;
        if (value) {
          out.write(Buffer.from(value));
          job.received += value.length;
        }
      }
      await new Promise<void>((resolve, reject) => {
        out.on('error', reject);
        out.end(() => resolve());
      });
      await fsp.rename(tmp, localPath);
      if (mtimeMs > 0) {
        // 对齐 mtime：不做的话下一轮比对会认为「远端又变了」，无限重传
        const t = new Date(mtimeMs);
        await fsp.utimes(localPath, t, t).catch(() => undefined);
      }
      job.done = true;
    } catch (err) {
      job.error = String((err as Error)?.message ?? err);
      job.done = true;
      await fsp.rm(tmp, { force: true }).catch(() => undefined);
    }
  })();

  return { jobId };
}

function progressOf(jobId: string): DownloadJob {
  const job = jobs.get(jobId);
  if (!job) return { received: 0, total: 0, done: true, cancelled: false, error: 'job not found' };
  if (job.done) {
    // 完成后再留一小会儿，让客户端取到最终进度；由 cancel/下一次下载清理
    setTimeout(() => jobs.delete(jobId), 60_000).unref?.();
  }
  return { ...job };
}

function cancelJob(jobId: string): { ok: true } {
  const job = jobs.get(jobId);
  if (job) job.cancelled = true;
  return { ok: true };
}
