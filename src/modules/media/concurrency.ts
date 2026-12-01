/**
 * 并发映射（媒体扫描用）：限制同时运行的任务数，结果保持输入顺序。
 */
export async function mapLimit<T, R>(
  items: T[],
  limit: number,
  fn: (item: T, index: number) => Promise<R>,
): Promise<R[]> {
  if (items.length === 0) return [];
  const out: R[] = new Array(items.length) as R[];
  let next = 0;

  async function worker(): Promise<void> {
    while (next < items.length) {
      const i = next++;
      out[i] = await fn(items[i], i);
    }
  }

  await Promise.all(Array.from({ length: Math.min(limit, items.length) }, () => worker()));
  return out;
}

/**
 * 把控制权交回事件循环。
 *
 * 为什么必须有这个：SQLite 驱动是**同步**的，`await sql\`...\`` 只是把已经跑完的
 * 结果包成 Promise，resolve 后继续排的是 **microtask** —— microtask 队列不跑空
 * 不会去处理 I/O。所以「循环里 await 几百次写库」并不会让 HTTP 请求插进来，
 * 表现就是扫描期间整站卡住、请求一起排队再一起返回。
 *
 * `setImmediate` 排的是 macrotask，轮询阶段会先处理 I/O 再回来，强制让出。
 * 批与批之间调一次即可（每次 ~0.1ms 开销，换来界面全程不卡）。
 */
export function yieldToLoop(): Promise<void> {
  return new Promise((resolve) => setImmediate(resolve));
}