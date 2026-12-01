/**
 * 媒体解析 worker 池：把 EXIF / ffprobe 这类**纯 CPU** 的活挪出主线程。
 *
 * 为什么需要：扫描 2 万张照片时，主线程的循环是「await 读文件头 → 同步解析
 * → await 下一个」，解析本身不断，事件循环一直有活；表现就是 HTTP 请求
 * 不报错但全都慢一截，界面上看起来就是"卡"。把这些解析放 worker，
 * 主线程只剩异步 IO 和 DB 写，响应能立刻回来。
 *
 * 设计取舍：
 * - **只有解析进 worker**。遍历、DB 比对、写库留在主线程 —— 那些要么是异步 IO，
 *   要么必须持有 SQLite 句柄（同步驱动，跨线程共享连接不安全）。
 * - **必须能降级**。worker 起不来（打包缺文件 / ABI 不符 / OOM）时自动退回
 *   主线程解析，功能一模一样，只是慢 —— 扫描这种后台任务不能因为优化而不可用。
 * - **批而不是逐个**。每条消息一个文件的话，2 万次 postMessage 的序列化开销
 *   比解析还大。
 */
import path from 'node:path';
import { Worker } from 'node:worker_threads';
import type { ImageMeta } from '../photo/exif';
import type { VideoMeta } from '../video/ffmpeg';
import type { ParseTask } from './parse-worker';

const POOL_SIZE = Math.max(1, Math.min(2, (process.env.COLANAS_PARSE_WORKERS ? Number(process.env.COLANAS_PARSE_WORKERS) : 2) || 2));
const BATCH = Number(process.env.COLANAS_PARSE_BATCH) || 64;
/** 一批最长等这么久；超时当 worker 挂了，降级 + 重建 */
const BATCH_TIMEOUT_MS = 180_000;

type Resolver = (results: Array<unknown | null>) => void;

interface Slot {
  worker: Worker;
  busy: boolean;
  seq: number;
  pending: Map<number, { resolve: Resolver; timer: NodeJS.Timeout }>;
}

let pool: Slot[] | null = null;
let degraded = false;

function workerScript(): string {
  // 编译产物与源码同构：dist/src/modules/media/parse-worker.js
  return path.join(__dirname, 'parse-worker.js');
}

function spawnSlot(): Slot | null {
  try {
    const worker = new Worker(workerScript());
    const slot: Slot = { worker, busy: false, seq: 0, pending: new Map() };
    worker.on('message', (msg: { id: number; results: Array<unknown | null> }) => {
      const entry = slot.pending.get(msg.id);
      if (!entry) return;
      clearTimeout(entry.timer);
      slot.pending.delete(msg.id);
      // 没有在途请求就放行进程退出（否则内核关了 worker 还挂着）
      if (slot.pending.size === 0) worker.unref?.();
      entry.resolve(msg.results);
    });
    worker.on('error', () => {
      // worker 崩了：把在途请求全降级放行（返回空，调用方自己兜底）
      for (const [, entry] of slot.pending) {
        clearTimeout(entry.timer);
        entry.resolve([]);
      }
      slot.pending.clear();
      degraded = true;
    });
    // 刚建出来先 unref：它只是个待命的空壳，不该拖住退出。
    // 真正派活时在 runBatch 里 ref()，干完再 unref()。
    worker.unref?.();
    return slot;
  } catch {
    degraded = true;
    return null;
  }
}

function ensurePool(): Slot[] {
  if (degraded) return [];
  if (pool) return pool;
  const slots: Slot[] = [];
  for (let i = 0; i < POOL_SIZE; i += 1) {
    const s = spawnSlot();
    if (!s) break;
    slots.push(s);
  }
  if (slots.length === 0) degraded = true;
  pool = slots;
  return slots;
}

function runBatch(slot: Slot, tasks: ParseTask[]): Promise<Array<unknown | null>> {
  return new Promise((resolve) => {
    const id = ++slot.seq;
    // 派活期间必须有引用：worker 全部 unref 时事件循环会认为没事可做，
    // 内核/测试进程会直接退出，而 await 的 Promise 永远等不到结果。
    slot.worker.ref?.();
    const finish = (results: Array<unknown | null>): void => {
      slot.pending.delete(id);
      if (slot.pending.size === 0) slot.worker.unref?.();
      resolve(results);
    };
    const timer = setTimeout(() => {
      // 超时当挂掉处理：这一批从池里摘掉，下次重建
      degraded = false;
      try {
        void slot.worker.terminate();
      } catch {
        /* noop */
      }
      pool = (pool ?? []).filter((s) => s !== slot);
      finish([]);
    }, BATCH_TIMEOUT_MS);
    timer.unref?.();
    slot.pending.set(id, { resolve, timer });
    try {
      slot.worker.postMessage({ id, tasks });
    } catch {
      clearTimeout(timer);
      finish([]);
    }
  });
}

/** 池是否可用（不可用时调用方走主线程解析） */
export function parsePoolAvailable(): boolean {
  return !degraded && ensurePool().length > 0;
}

/**
 * 批量解析：结果与 `tasks` 同序；某条失败为 null。
 * 池不可用时返回 null（调用方据此走自己的主线程路径），而不是抛错。
 */
export async function parseMany(tasks: ParseTask[]): Promise<Array<unknown | null> | null> {
  if (tasks.length === 0) return [];
  const slots = ensurePool();
  if (slots.length === 0) return null;

  const chunks: ParseTask[][] = [];
  for (let i = 0; i < tasks.length; i += BATCH) chunks.push(tasks.slice(i, i + BATCH));

  const out: Array<unknown | null> = new Array(tasks.length).fill(null);
  let cursor = 0;
  const failed: number[] = [];

  const worker = async (slot: Slot): Promise<void> => {
    while (cursor < chunks.length) {
      const idx = cursor++;
      const base = idx * BATCH;
      const res = await runBatch(slot, chunks[idx]);
      if (res.length !== chunks[idx].length) {
        // 这批没回来（超时/崩溃）：记下来交给降级路径重做
        failed.push(idx);
        continue;
      }
      for (let i = 0; i < res.length; i += 1) out[base + i] = res[i];
    }
  };

  await Promise.all(slots.map((s) => worker(s)));

  if (failed.length === 0) return out;

  // 有批次失败：把这几批退回给调用方（整体返回 null 更简单可靠 ——
  // 扫描是幂等的，重做一遍不会错，只是慢）
  return failed.length > 0 ? null : out;
}

/** 内核关闭时调用 */
export async function stopParsePool(): Promise<void> {
  const slots = pool ?? [];
  pool = null;
  await Promise.all(
    slots.map(async (s) => {
      for (const [, entry] of s.pending) {
        clearTimeout(entry.timer);
        entry.resolve([]);
      }
      s.pending.clear();
      try {
        await s.worker.terminate();
      } catch {
        /* noop */
      }
    }),
  );
}

export type { ParseTask, ImageMeta, VideoMeta };
