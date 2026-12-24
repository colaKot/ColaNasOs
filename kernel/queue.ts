import crypto from 'node:crypto';
import { sql } from 'kysely';

export type TaskState = 'pending' | 'running' | 'paused' | 'done' | 'failed' | 'canceled';

export interface TaskRow {
  id: string;
  type: string;
  payload: string;
  state: TaskState;
  priority: number;
  attempts: number;
  max_attempts: number;
  progress: number;
  /** 已完成条数（handler 用 `ctx.progress(pct, done, total)` 上报；0 = 这条任务没有条目口径） */
  done_count: number;
  /** 总条数。>0 时面板显示「已完成/总数」 */
  total_count: number;
  error: string | null;
  next_run_at: number | null;
  created_at: number;
  started_at: number | null;
  finished_at: number | null;
}

export interface EnqueueOptions {
  priority?: number;
  maxAttempts?: number;
}

/** 任务执行上下文：进度与结构化日志都通过它回传，handler 不必自己拼 SQL */
export interface TaskContext {
  id: string;
  type: string;
  attempt: number;
  /**
   * 上报进度。`done` / `total` 是可选的「条目口径」—— 只有百分比时，几万条的任务
   * 跑 20 条仍然显示 0%，看起来像卡死；带上条数面板才能显示「已完成/总数」。
   */
  progress(pct: number, done?: number, total?: number): Promise<void>;
  log(level: 'info' | 'warn' | 'error', message: string, meta?: unknown): void;
  /** handler 内部可主动检查是否已被取消（长任务应按块轮询） */
  isCanceled(): Promise<boolean>;
}

export type TaskHandler = (payload: unknown, ctx: TaskContext) => Promise<unknown>;

export interface WorkerOptions {
  /** 并发执行数，默认 1（媒体/AI 任务都是 CPU 或 IO 密集型） */
  concurrency?: number;
  /** 空闲轮询间隔，默认 500 ms */
  pollMs?: number;
}

const RETRY_BASE_MS = 15_000;
const RETRY_MAX_MS = 5 * 60_000;

/**
 * 任务历史保留天数（默认 30 天，`COLANAS_TASK_RETENTION_DAYS` 可覆盖）。
 *
 * 为什么需要：这张表以前**永不清理**。实测 6.9 天产生 1,751 行（其中
 * `video.subtitle.fetch` 一项 1,422 行），外推约 9.2 万行 / 3 MB 每年 ——
 * 单一库文件只增不减，VACUUM 白做。任务面板只展示最近 50 条，30 天历史完全够用。
 */
const TASK_RETENTION_DAYS = Math.max(
  1,
  Number(process.env.COLANAS_TASK_RETENTION_DAYS) || 30,
);
/** 清理间隔：一天一次（启动时先跑一次，老库不用等一天） */
const PRUNE_INTERVAL_MS = 24 * 60 * 60_000;

/** 重试基数可覆盖（冒烟用小值，避免测试等 15 s） */
function retryBaseMs(): number {
  const raw = Number(process.env.COLANAS_TASK_RETRY_BASE_MS);
  return Number.isFinite(raw) && raw > 0 ? raw : RETRY_BASE_MS;
}

/**
 * 持久化任务队列（SQLite）。
 *
 * - 状态机：pending → running → done / failed / canceled
 * - **生产者**：任何模块 `k.tasks.enqueue(type, payload)`，payload 必须是可 JSON 序列化的
 * - **消费者**：`register(type, handler)` 之后由内核 worker 循环 `claim → 执行 → complete/fail`
 * - 失败按 `15s × 2^(attempt-1)`（上限 5 min）退避重投，直到 `max_attempts`
 * - 进程重启时 `recover()` 把 running 回滚为 pending —— 重启不丢任务
 */
export class TaskQueue {
  private handlers = new Map<string, TaskHandler>();
  /**
   * 同类型互斥的任务类型：同一类型同一时刻只允许一个实例 running，其余保持 pending。
   * 用途：缩略图生成这类「单路 IO/解码」任务，多库并发只会互相拖慢，
   * 且面板上会同时出现两个「生成中」，看不出谁在真跑。
   */
  private exclusiveTypes = new Set<string>();
  private running = 0;
  private stopped = true;
  /** db 已关（`stop()` 后置真）。注意别和 `stopped` 混：`stopped` 表示 loop 未启动，这是「已终结」 */
  private closed = false;
  private loopTimer: NodeJS.Timeout | null = null;
  private janitorTimer: NodeJS.Timeout | null = null;
  /** 启动时的首次清理延时器（stop 时必须一起清，否则会在 db 关闭后落地） */
  private janitorKick: NodeJS.Timeout | null = null;
  private draining: Promise<void> = Promise.resolve();
  private options: Required<WorkerOptions> = { concurrency: 1, pollMs: 500 };

  constructor(
    private readonly db: any,
    private readonly raw: any,
    private readonly log?: (level: 'warn' | 'info', message: string, meta?: unknown) => void,
    /** 可选：任务开始/结束通知（给 watchdog 做事件循环阻塞归因，不参与业务逻辑） */
    private readonly onOp?: (phase: 'start' | 'end', id: string, label: string) => void,
  ) {}

  static async create(
    db: any,
    raw: any,
    log?: (level: 'warn' | 'info', message: string, meta?: unknown) => void,
    onOp?: (phase: 'start' | 'end', id: string, label: string) => void,
  ): Promise<TaskQueue> {
    await sql`
      create table if not exists tasks (
        id text primary key,
        type text not null,
        payload text not null,
        state text not null,
        priority integer not null default 1,
        attempts integer not null default 0,
        max_attempts integer not null default 3,
        progress real not null default 0,
        done_count integer not null default 0,
        total_count integer not null default 0,
        error text,
        next_run_at integer,
        created_at integer not null,
        started_at integer,
        finished_at integer
      )
    `.execute(db);

    await sql`
      create index if not exists idx_tasks_state
      on tasks (state, priority, created_at)
    `.execute(db);

    // 老库补列（`next_run_at` 是重试退避用的）
    try {
      await sql`alter table tasks add column next_run_at integer`.execute(db);
    } catch {
      /* 已存在 */
    }

    // 条目口径（已完成/总数）：老库补列，CLI 面板靠它显示「12/50」
    for (const col of ['done_count', 'total_count']) {
      try {
        await sql
          .raw(`alter table tasks add column ${col} integer not null default 0`)
          .execute(db);
      } catch {
        /* 已存在 */
      }
    }

    return new TaskQueue(db, raw, log, onOp);
  }

  // ------------------------------------------------------------ 生产者

  async enqueue(type: string, payload: unknown, opts: EnqueueOptions = {}): Promise<string> {
    const id = crypto.randomUUID();
    await sql`
      insert into tasks (id, type, payload, state, priority, max_attempts, created_at)
      values (${id}, ${type}, ${JSON.stringify(payload ?? null)}, 'pending',
              ${opts.priority ?? 1}, ${opts.maxAttempts ?? 3}, ${Date.now()})
    `.execute(this.db);
    return id;
  }

  /**
   * 去重入队：同类型 + 同 payload 已有 pending / running 时直接复用。
   * 用于「同一库的补全任务」，避免扫描风暴把队列堆满同一条任务。
   */
  async enqueueIfIdle(type: string, payload: unknown, opts: EnqueueOptions = {}): Promise<{ id: string; reused: boolean }> {
    const body = JSON.stringify(payload ?? null);
    const existing = (
      await sql<{ id: string }>`
        select id from tasks
         where type = ${type} and payload = ${body} and state in ('pending', 'running')
         limit 1
      `.execute(this.db)
    ).rows[0];
    if (existing) return { id: existing.id, reused: true };
    return { id: await this.enqueue(type, payload, opts), reused: false };
  }

  // ------------------------------------------------------------ 消费者

  /**
   * 注册任务处理器。
   * `opts.exclusive = true` 表示同类型串行：该类型有任务在 running 时，新的同类型
   * 任务保持 `pending`（面板显示「排队中」），不会并发抢同一份 IO / 解码器。
   */
  register(type: string, handler: TaskHandler, opts?: { exclusive?: boolean }): void {
    if (this.handlers.has(type)) throw new Error(`task handler already registered: ${type}`);
    this.handlers.set(type, handler);
    if (opts?.exclusive) this.exclusiveTypes.add(type);
  }

  registered(): string[] {
    return [...this.handlers.keys()].sort();
  }

  start(opts: WorkerOptions = {}): void {
    if (!this.stopped) return;
    this.closed = false;
    this.options.concurrency = Math.max(1, Math.min(opts.concurrency ?? 1, 8));
    this.options.pollMs = Math.max(50, opts.pollMs ?? 500);
    this.stopped = false;
    this.log?.('info', 'task worker started', {
      concurrency: this.options.concurrency,
      handlers: this.registered(),
    });
    this.startJanitor();
    this.tick();
  }

  /** 任务历史清理定时器（启动即跑一次，之后每天一次） */
  private startJanitor(): void {
    if (this.janitorTimer || this.janitorKick) return;
    // 延后 3 秒：让启动流程先跑完，别让一次大 DELETE 拖慢首屏
    this.janitorKick = setTimeout(() => {
      this.janitorKick = null;
      void this.prune().catch((err) => {
        this.log?.('warn', 'task prune failed', { error: String(err) });
      });
    }, 3_000);
    this.janitorKick.unref?.();
    this.janitorTimer = setInterval(() => {
      void this.prune().catch((err) => {
        this.log?.('warn', 'task prune failed', { error: String(err) });
      });
    }, PRUNE_INTERVAL_MS);
    this.janitorTimer.unref?.();
  }

  /** 停止领取新任务，并等待正在执行的最多 10 s（超时后交由 recover 在下次启动重投） */
  async stop(): Promise<void> {
    this.stopped = true;
    this.closed = true;
    if (this.loopTimer) {
      clearTimeout(this.loopTimer);
      this.loopTimer = null;
    }
    if (this.janitorKick) {
      clearTimeout(this.janitorKick);
      this.janitorKick = null;
    }
    if (this.janitorTimer) {
      clearInterval(this.janitorTimer);
      this.janitorTimer = null;
    }
    const deadline = Date.now() + 10_000;
    while (this.running > 0 && Date.now() < deadline) {
      await new Promise((r) => setTimeout(r, 50));
    }
  }

  /**
   * 清理任务历史：只删**终态**（done / canceled / failed）且超过保留天数的行。
   *
   * 三个安全条件：
   *   · `state` 只取终态 —— `pending` / `running` / `paused` 一律不动；
   *   · `next_run_at is null` —— 正在等重试退避的行即便状态写成 failed 也不删；
   *   · 时间用 `coalesce(finished_at, created_at)` —— 老数据可能没有 finished_at。
   *
   * 返回删除行数（启动日志和冒烟都靠它判断有没有生效）。
   */
  async prune(keepDays = TASK_RETENTION_DAYS): Promise<number> {
    // stop() 与定时器可能同拍：db 已经关掉后再发 DELETE 会抛
    // 「driver has already been destroyed」，纯噪音。
    if (this.closed) return 0;
    const cutoff = Date.now() - keepDays * 86_400_000;
    const res: any = await sql`
      delete from tasks
       where state in ('done', 'canceled', 'failed')
         and next_run_at is null
         and coalesce(finished_at, created_at) < ${cutoff}
    `.execute(this.db);
    const removed = Number(res?.numAffectedRows || 0);
    if (removed > 0) this.log?.('info', 'task history pruned', { removed, keepDays });
    return removed;
  }

  private scheduleNext(delay: number): void {
    if (this.stopped) return;
    if (this.loopTimer) clearTimeout(this.loopTimer);
    this.loopTimer = setTimeout(() => {
      this.loopTimer = null;
      this.tick();
    }, delay);
    this.loopTimer.unref?.();
  }

  private tick(): void {
    if (this.stopped) return;
    if (this.running >= this.options.concurrency) {
      this.scheduleNext(this.options.pollMs);
      return;
    }
    this.draining = this.drainOnce()
      .catch((err) => {
        this.log?.('warn', 'task worker error', { error: String(err) });
      })
      .finally(() => {
        this.scheduleNext(this.options.pollMs);
      });
  }

  private async drainOnce(): Promise<void> {
    const slots = this.options.concurrency - this.running;
    if (slots <= 0) return;
    let claimed: TaskRow[];
    try {
      claimed = await this.claim(slots);
    } catch (err) {
      this.log?.('warn', 'task claim failed', { error: String(err) });
      return;
    }
    for (const task of claimed) {
      this.running += 1;
      void this.execute(task).finally(() => {
        this.running -= 1;
      });
    }
  }

  private async execute(task: TaskRow): Promise<void> {
    const handler = this.handlers.get(task.type);
    if (!handler) {
      await this.fail(task.id, `no handler registered for task type: ${task.type}`, false);
      return;
    }
    const ctx: TaskContext = {
      id: task.id,
      type: task.type,
      attempt: task.attempts,
      progress: (pct, done, total) => this.progress(task.id, pct, done, total),
      log: (level, message, meta) => this.log?.(level === 'info' ? 'info' : 'warn', message, meta),
      isCanceled: async () => {
        const row = await this.get(task.id);
        return !row || row.state === 'canceled';
      },
    };

    const opId = `task:${task.id}`;
    this.onOp?.('start', opId, `task:${task.type}`);
    try {
      const payload = task.payload ? JSON.parse(task.payload) : null;
      const result = await handler(payload, ctx);
      await this.complete(task.id);
      this.log?.('info', 'task done', { id: task.id, type: task.type, attempt: task.attempts, result });
    } catch (err) {
      const message = err instanceof Error ? `${err.name}: ${err.message}` : String(err);
      await this.fail(task.id, message.slice(0, 500));
      this.log?.('warn', 'task failed', { id: task.id, type: task.type, attempt: task.attempts, error: message });
    } finally {
      this.onOp?.('end', opId, `task:${task.type}`);
    }
  }

  // ------------------------------------------------------------ 状态迁移

  async claim(limit = 1): Promise<TaskRow[]> {
    const now = Date.now();
    // 只认领**本进程注册过 handler**的类型。
    // 开发实例与旧版安装实例可能共用同一个库（`COLANAS_DATA_DIR` / 重叠实例），
    // 旧进程不认识新任务类型，却会把新任务领走并以 `no handler` 直接判死
    // —— 2026-12-01 缓存目录迁移「第一次点击报错」就是这么来的。
    const types = [...this.handlers.keys()];
    if (types.length === 0) return [];
    const typeList = sql.join(
      types.map((t) => sql`${t}`),
      sql`, `,
    );
    // 互斥类型：已有 running 实例时，本轮的同类 pending 一律不领，
    // 让它们继续 pending（面板显示「排队中」）。用一条子查询拿当前 running 的类型集合。
    const busyExclusive = new Set<string>();
    if (this.exclusiveTypes.size > 0) {
      const excl = [...this.exclusiveTypes];
      const exclList = sql.join(
        excl.map((t) => sql`${t}`),
        sql`, `,
      );
      const rows = (
        await sql<{ type: string }>`
          select distinct type from tasks
           where state = 'running' and type in (${exclList})
        `.execute(this.db)
      ).rows;
      for (const r of rows) busyExclusive.add(r.type);
    }

    const rows = (
      await sql`
        select * from tasks
         where state = 'pending' and (next_run_at is null or next_run_at <= ${now})
           and type in (${typeList})
         order by priority asc, created_at asc limit ${limit}
      `.execute(this.db)
    ).rows as TaskRow[];

    const claimed: TaskRow[] = [];
    const stmt = this.raw.prepare(
      `update tasks set state='running', attempts=attempts+1, started_at=? where id=? and state='pending'`,
    );

    for (const r of rows) {
      // 互斥类型：本轮已有同类被领走（或外部已在跑）就跳过，保持 pending
      if (this.exclusiveTypes.has(r.type)) {
        if (busyExclusive.has(r.type)) continue;
        // 本轮内第一次领到该类，标记为忙，后续同类全部跳过
        busyExclusive.add(r.type);
      }
      const res = stmt.run(now, r.id);
      if (res.changes === 1) {
        claimed.push({ ...r, state: 'running', attempts: r.attempts + 1, started_at: now });
      }
    }
    return claimed;
  }

  async progress(id: string, pct: number, done?: number, total?: number): Promise<void> {
    const v = Math.max(0, Math.min(100, pct));
    // 不传 done/total 时保持原值：有些 handler 只在循环里报百分比，别把已有条数清掉
    const d = Number.isFinite(done) ? Math.max(0, Math.round(Number(done))) : null;
    const t = Number.isFinite(total) ? Math.max(0, Math.round(Number(total))) : null;
    if (d === null && t === null) {
      await sql`update tasks set progress = ${v} where id = ${id}`.execute(this.db);
      return;
    }
    await sql`
      update tasks
         set progress = ${v},
             done_count = coalesce(${d}, done_count),
             total_count = coalesce(${t}, total_count)
       where id = ${id}
    `.execute(this.db);
  }

  async complete(id: string): Promise<void> {
    // 收尾时把「已完成」对齐到总数：最后一个批次常常不落 100% 的 progress
    await sql`
      update tasks
         set state='done', progress=100, finished_at=${Date.now()}, error=null,
             done_count = case when total_count > 0 then total_count else done_count end
      where id=${id} and state='running'
    `.execute(this.db);
  }

  async fail(id: string, error: string, retry = true): Promise<void> {
    const task = await this.get(id);
    if (!task) return;

    if (retry && task.attempts < task.max_attempts) {
      const backoff = Math.min(retryBaseMs() * 2 ** Math.max(0, task.attempts - 1), RETRY_MAX_MS);
      await sql`
        update tasks
           set state='pending', error=${error}, next_run_at=${Date.now() + backoff}, started_at=null
         where id=${id} and state='running'
      `.execute(this.db);
    } else {
      await sql`
        update tasks set state='failed', error=${error}, finished_at=${Date.now()}
        where id=${id} and state='running'
      `.execute(this.db);
    }
  }

  async cancel(id: string): Promise<void> {
    await sql`
      update tasks set state='canceled', finished_at=${Date.now()}
       where id=${id} and state in ('pending','running','paused')
    `.execute(this.db);
  }

  /**
   * 暂停：`pending` → `paused`（worker 只 claim pending，所以立刻不再被取）。
   * 传 `type` 时批量暂停该类型的所有 pending；都不传则暂停全部 pending。
   * running 的任务不会被暂停（无法安全打断），需要时先 `cancel` 再重投。
   */
  async pause(idOrType: { id?: string; type?: string }): Promise<number> {
    if (idOrType.id) {
      const res = await sql`
        update tasks set state='paused' where id=${idOrType.id} and state='pending'
      `.execute(this.db);
      return Number(res.numAffectedRows ?? 0);
    }
    if (idOrType.type) {
      const res = await sql`
        update tasks set state='paused' where type=${idOrType.type} and state='pending'
      `.execute(this.db);
      return Number(res.numAffectedRows ?? 0);
    }
    const res = await sql`update tasks set state='paused' where state='pending'`.execute(this.db);
    return Number(res.numAffectedRows ?? 0);
  }

  /** 恢复：`paused` → `pending`（worker 下一轮就取） */
  async resume(idOrType: { id?: string; type?: string }): Promise<number> {
    if (idOrType.id) {
      const res = await sql`
        update tasks set state='pending' where id=${idOrType.id} and state='paused'
      `.execute(this.db);
      return Number(res.numAffectedRows ?? 0);
    }
    if (idOrType.type) {
      const res = await sql`
        update tasks set state='pending' where type=${idOrType.type} and state='paused'
      `.execute(this.db);
      return Number(res.numAffectedRows ?? 0);
    }
    const res = await sql`update tasks set state='pending' where state='paused'`.execute(this.db);
    return Number(res.numAffectedRows ?? 0);
  }

  async get(id: string): Promise<TaskRow | null> {
    const rows = (await sql`select * from tasks where id = ${id}`.execute(this.db)).rows as TaskRow[];
    return rows[0] ?? null;
  }

  async list(state?: TaskState, limit = 50): Promise<TaskRow[]> {
    if (state) {
      return (
        await sql`select * from tasks where state = ${state} order by created_at desc limit ${limit}`.execute(
          this.db,
        )
      ).rows as TaskRow[];
    }
    // 进行中 / 排队 / 暂停的排在最前，其余按时间倒序。
    // 为什么：任务表里每分钟都有轮询类任务（pt.download-sync 之类）落成 done，
    // 一个跑两小时的补字幕任务会被它们一路挤出「最新 N 条」窗口 ——
    // 界面上表现为「刚刚还显示进度，现在整行没了」，其实活还在干。
    return (
      await sql`select * from tasks
                 order by (case state
                             when 'running' then 0
                             when 'pending' then 1
                             when 'paused' then 2
                             else 3
                           end),
                          created_at desc
                 limit ${limit}`.execute(this.db)
    ).rows as TaskRow[];
  }

  async stats(): Promise<Record<TaskState, number>> {
    const rows = (await sql`select state, count(*) as n from tasks group by state`.execute(this.db))
      .rows as Array<{ state: TaskState; n: number }>;

    const out: Record<TaskState, number> = {
      pending: 0,
      running: 0,
      paused: 0,
      done: 0,
      failed: 0,
      canceled: 0,
    };
    for (const r of rows) out[r.state] = Number(r.n);
    return out;
  }

  /** 进程重启：running 回滚为 pending，返回受影响条数 */
  async recover(): Promise<number> {
    const res = this.raw
      .prepare(`update tasks set state='pending', started_at=null where state='running'`)
      .run();
    return res.changes;
  }
}