import type { Logger } from './list';

/**
 * 「文件即将被覆盖」钩子。
 *
 * 同步的 NAS 端历史版本需要在 `files/merge` 覆盖旧文件**之前**把旧内容存一份，
 * 但 files 模块不该反向依赖 sync（两边都会变大，还容易成环）。这里留一个
 * 单槽钩子：sync 模块在 register 时挂上实现，files 只管调用。
 *
 * 约定：钩子失败**不能阻断上传** —— 宁可这次没留底，也不能让用户传不上去。
 */
export type FileOverwriteHook = (absPath: string, uid: string, log?: Logger) => Promise<void>;

let hook: FileOverwriteHook | null = null;

export function setFileOverwriteHook(fn: FileOverwriteHook | null): void {
  hook = fn;
}

export async function runFileOverwriteHook(
  absPath: string,
  uid: string,
  log?: Logger,
): Promise<void> {
  if (!hook) return;
  try {
    await hook(absPath, uid, log);
  } catch (err) {
    // 留底失败不能变成上传失败：只在日志里留一条
    log?.debug(
      { path: absPath, err: String((err as Error)?.message ?? err), warn: true },
      'files.overwriteHook.failed',
    );
  }
}
