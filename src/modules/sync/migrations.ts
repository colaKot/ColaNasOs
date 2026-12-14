import path from 'node:path';
import { sql } from 'kysely';
import type { Migration } from '../../../kernel/migrator';

export const SYNC_MIGRATIONS: Migration[] = [
    {
      id: '005_sync_jobs',
      async up(db) {
        await sql`
          create table if not exists sync_jobs (
            id text primary key,
            source text not null,
            target text not null,
            policy text not null default 'skip',
            copied integer not null default 0,
            skipped integer not null default 0,
            conflicts integer not null default 0,
            bytes integer not null default 0,
            created_at integer not null
          )
        `.execute(db);
        await sql`
          create table if not exists sync_conflicts (
            id text primary key,
            job_id text not null,
            path text not null,
            created_at integer not null,
            resolved integer not null default 0,
            resolution text
          )
        `.execute(db);
      },
    },
    {
      id: '061_sync_v2',
      async up(db) {
        await sql`
          create table if not exists sync_tasks (
            id text primary key,
            uid text not null default '',
            device_id text not null,
            device_name text not null default '',
            mode text not null default 'bidirectional',
            status text not null default 'idle',
            local_dir text not null,
            remote_dir text not null,
            include_json text not null default '[]',
            exclude_json text not null default '[]',
            created_at integer not null,
            updated_at integer not null,
            last_run_at integer,
            last_error text
          )
        `.execute(db);
        await sql`
          create table if not exists sync_baseline (
            task_id text not null,
            rel_path text not null,
            size integer not null,
            mtime_ms integer not null,
            updated_at integer not null,
            primary key (task_id, rel_path)
          )
        `.execute(db);
        await sql`
          create table if not exists sync_runs (
            id text primary key,
            task_id text not null,
            started_at integer not null,
            finished_at integer not null,
            status text not null,
            uploaded integer not null default 0,
            downloaded integer not null default 0,
            deleted_local integer not null default 0,
            deleted_remote integer not null default 0,
            skipped integer not null default 0,
            conflicts integer not null default 0,
            bytes integer not null default 0,
            detail_json text
          )
        `.execute(db);
        await sql`
          create index if not exists idx_sync_runs_task
          on sync_runs (task_id, finished_at desc)
        `.execute(db);
        await sql`
          create index if not exists idx_sync_tasks_uid
          on sync_tasks (uid, updated_at desc)
        `.execute(db);
      },
    },
    {
      id: '095_sync_task_name',
      async up(db) {
        // 1:1：任务必须有名字，同设备多任务才分得清；老任务回退显示设备名
        await sql`
          alter table sync_tasks add column name text not null default ''
        `.execute(db);
      },
    },
    {
      id: '096_sync_task_config',
      async up(db) {
        // 结构化过滤（大小 / 隐藏文件 / 扩展名）与任务策略（按需/间隔/冲突/删除传播）
        await sql`
          alter table sync_tasks add column filter_json text not null default '{}'
        `.execute(db);
        await sql`
          alter table sync_tasks add column sync_json text not null default '{}'
        `.execute(db);
      },
    },
    {
      id: '097_sync_task_client',
      async up(db) {
        // 任务按「用户 + 客户端机器」隔离：同一个账号在两台电脑上各看各的；
        // 同一台机器上的主客户端与独立的同步客户端共用同一个 client_id（见
        // nas_core 的 clientIdOf：桌面端取机器名，其它端取本地持久化随机 id）。
        const cols = await sql<{ name: string }>`pragma table_info(sync_tasks)`.execute(db);
        if (!cols.rows.some((c) => c.name === 'client_id')) {
          await sql`
            alter table sync_tasks add column client_id text not null default ''
          `.execute(db);
        }
        await sql`
          create index if not exists idx_sync_tasks_client
            on sync_tasks (uid, client_id, updated_at desc)
        `.execute(db);
      },
    },
    {
      id: '196_sync_end_rules',
      async up(db) {
        // 上下行分开过滤：`include_json` / `exclude_json` 是上传（本地扫描）用的规则，
        // 这两列是下载（远端扫描）用的。老任务留空 = 沿用本地那份，行为不变。
        const cols = await sql<{ name: string }>`pragma table_info(sync_tasks)`.execute(db);
        const has = (name: string) => cols.rows.some((c) => c.name === name);
        if (!has('include_remote_json')) {
          await sql`
            alter table sync_tasks add column include_remote_json text not null default '[]'
          `.execute(db);
        }
        if (!has('exclude_remote_json')) {
          await sql`
            alter table sync_tasks add column exclude_remote_json text not null default '[]'
          `.execute(db);
        }
      },
    },
    {
      id: '203_sync_versions',
      async up(db) {
        // NAS 端历史版本：覆盖 / 删除远端文件前先把旧内容存一份。
        // 物理文件在 `<dataDir>/sync-versions/<taskId>/…`（在 files 根之外，
        // 不会被扫到、不会被同步回去、也不进全局回收站）。
        await sql`
          create table if not exists sync_versions (
            id text primary key,
            task_id text not null,
            uid text not null default '',
            rel_path text not null,
            reason text not null,
            size integer not null,
            mtime_ms integer not null,
            created_at integer not null,
            stored_rel text not null
          )
        `.execute(db);
        await sql`
          create index if not exists idx_sync_versions_task
            on sync_versions (task_id, rel_path, created_at)
        `.execute(db);
      },
    },
];
