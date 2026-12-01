/**
 * 媒体解析 worker（`parse-pool.ts` 的对端）。
 *
 * 职责只有一个：**跑解析**。遍历目录、比对数据库、写库全部留在主线程 ——
 * 那三件事要么是异步 IO（会让出事件循环），要么必须拿 DB 句柄；
 * 真正把主线程顶住的是 EXIF / 文件头解析这类纯 CPU 活（2 万张照片
 * 就是几十秒，中间只有读文件的 await，事件循环一直有活干，请求全变慢）。
 *
 * 协议：`{ id, tasks: ParseTask[] }` → `{ id, results: Array<Meta | null> }`
 * 保持与输入同序；单条失败给 null，不整批重来。
 */
import { parentPort } from 'node:worker_threads';
import { readMediaMeta } from '../photo/media-meta';
import { probeVideo } from '../video/ffmpeg';
import { ingestNfo } from '../video/nfo-ingest';

export interface ParseTask {
  /**
   * `media` = 相册口径（`readMediaMeta`，图片读 EXIF、视频交给 ffprobe 后统一成 ImageMeta）；
   * `probe` = 影视库口径（`probeVideo`，只要编解码 / 时长 / HDR 标记）；
   * `nfo`   = 读片源同目录的 .nfo 与海报（`ingestNfo`，只读本地不联网）。
   * 用解析器而不是文件类型命名 —— 相册库里的视频走的是 `media`。
   */
  kind: 'media' | 'probe' | 'nfo';
  abs: string;
  size?: number;
  /** 已由主线程算好的同名配对视频（省掉 worker 内一次 readdir） */
  paired?: { path: string; size: number } | null;
}

export type ParseResult = unknown | null;

const port = parentPort;
if (!port) {
  // 被当成普通模块 require 了（测试 / 降级路径），什么都不做。
  process.emitWarning('parse-worker loaded outside worker_threads');
}

port?.on('message', (msg: { id: number; tasks: ParseTask[] }) => {
  void (async () => {
    const results: ParseResult[] = [];
    for (const t of msg.tasks) {
      try {
        if (t.kind === 'probe') {
          results.push(await probeVideo(t.abs));
        } else if (t.kind === 'nfo') {
          results.push(await ingestNfo(t.abs));
        } else {
          results.push(await readMediaMeta(t.abs, t.size ?? 0, t.paired ?? null));
        }
      } catch {
        // 单条读不到就是这一条没元数据，和主线程解析时的行为一致
        results.push(null);
      }
    }
    port.postMessage({ id: msg.id, results });
  })();
});
