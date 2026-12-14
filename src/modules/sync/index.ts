import type { ServerModule } from '../../../kernel/types';

import { setFileOverwriteHook } from '../files/overwrite-hook';
import { SYNC_MIGRATIONS } from './migrations';
import { makeSyncHelpers } from './helpers';
import { registerSyncJobs } from './routes/jobs';
import { registerSyncTasks } from './routes/tasks';
import { registerSyncVersions } from './routes/versions';
import { matchVersionedTask, pruneAll, snapshot, versionsRoot } from './versions';
import { setSyncInternalDirs } from './util';

/**
 * SP3-12 sync（p2p / remote 已随 service 取消，这里只做同步任务本体）。
 *
 *   POST /api/v1/sync/run               执行一次同步（merge 语义，不删除目标多余文件）
 *   GET  /api/v1/sync/jobs              任务历史
 *   GET  /api/v1/sync/diff              只读差异预览
 *   GET  /api/v1/sync/conflicts         冲突列表
 *   POST /api/v1/sync/conflicts/resolve 冲突裁决（source / target）
 *
 * 冲突策略：overwrite（源覆盖）/ skip（记录冲突，目标不动）/ rename（目标改名为 *.conflict-<ts>）
 * 断点续传：本模块按文件粒度记录进度，跨设备大文件续传复用 files 的分片上传。
 */
export const sync: ServerModule = {
  id: 'sync',
  prefix: '/api/v1/sync',
  permissions: ['sync:read', 'sync:write'],

  migrations: SYNC_MIGRATIONS,

  async register(app, k) {

    const h = makeSyncHelpers(k);
    await registerSyncJobs(app, k, h);
    await registerSyncTasks(app, k, h);
    await registerSyncVersions(app, k, h);

    // 版本库目录不在 files 根内，但开发环境 / 用户自定 `COL ANAS_FILES_ROOT`
    // 时它可能落进某个同步根 —— 扫描时显式跳过，免得「版本被同步回本地」。
    setSyncInternalDirs([versionsRoot(k.paths.dataDir)]);

    // 覆盖前留底：files/merge 通过钩子回调，files 不反向依赖 sync
    setFileOverwriteHook(async (abs, uid, log) => {
      const match = await matchVersionedTask(k.db, abs, uid);
      if (!match) return;
      const id = await snapshot(
        k.db,
        k.paths.dataDir,
        match.task,
        match.relPath,
        abs,
        'overwrite',
        match.cfg,
      );
      if (!id) log?.debug?.({ path: abs }, 'sync.version.skipped');
    });

    // 配置改小（份数 / 天数 / 总量）后不用等下一次覆盖才生效：每 6 小时全量清一次。
    // unref：测试里起一堆内核实例也不会把进程钉住。
    const timer = setInterval(() => {
      void pruneAll(k.db, k.paths.dataDir).catch(() => undefined);
    }, 6 * 3600 * 1000);
    timer.unref?.();
  },
};
