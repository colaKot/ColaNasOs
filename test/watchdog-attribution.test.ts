import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { createWatchdog } from '../kernel/watchdog';

/** 忙等同步阻塞主线程 ms 毫秒（会被 monitorEventLoopDelay 记为事件循环延迟；Atomics.wait 不会） */
function blockSync(ms: number): void {
  const end = Date.now() + ms;
  while (Date.now() < end) {
    /* spin */
  }
}

test('事件循环阻塞会带出在途请求归因（suspects）', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-watchdog-'));
  try {
    const wd = createWatchdog({ dataDir: dir, thresholds: { loopWarnMs: 100, loopDelayMs: 60_000 } });
    wd.start();
    // 先让 monitorEventLoopDelay 的 20ms 采样定时器真正跑起来，否则紧接着的同步阻塞测不到
    await new Promise((r) => setTimeout(r, 120));
    wd.noteOpStart('req:1', 'GET /api/v1/photo/growth/items');
    blockSync(400);
    // 让 monitorEventLoopDelay 的采样定时器先跑一轮，把刚才的延迟记进直方图
    await new Promise((r) => setTimeout(r, 80));
    // 直接触发一次采样（生产里由 5s 定时器调用），不等真实 5s 窗口
    (wd as unknown as { sampleLoop: () => void }).sampleLoop();
    wd.stop();

    const lines = fs
      .readFileSync(path.join(dir, 'watchdog.log'), 'utf-8')
      .trim()
      .split('\n')
      .map((l) => JSON.parse(l));
    const blocked = lines.find((l) => l.msg === 'event loop blocked');
    assert.ok(blocked, 'should emit event loop blocked');
    assert.ok(Array.isArray(blocked.suspects), 'blocked event should carry suspects');
    assert.equal(blocked.suspects[0].op, 'GET /api/v1/photo/growth/items');
    assert.ok(blocked.suspects[0].overlapMs >= 100, `overlapMs=${blocked.suspects[0].overlapMs}`);
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});

test('已结束且早于窗口的操作不会出现在 suspects 里', async () => {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-watchdog-'));
  try {
    const wd = createWatchdog({ dataDir: dir, thresholds: { loopWarnMs: 100, loopDelayMs: 60_000 } });
    wd.start();
    await new Promise((r) => setTimeout(r, 120));
    // 上一窗口的请求已结束：把采样起点推到它结束之后
    wd.noteOpStart('req:old', 'GET /api/v1/old');
    wd.noteOpEnd('req:old');
    (wd as unknown as { lastLoopSampleAt: number }).lastLoopSampleAt = Date.now() + 1;
    blockSync(300);
    await new Promise((r) => setTimeout(r, 80));
    (wd as unknown as { sampleLoop: () => void }).sampleLoop();
    wd.stop();

    const lines = fs
      .readFileSync(path.join(dir, 'watchdog.log'), 'utf-8')
      .trim()
      .split('\n')
      .map((l) => JSON.parse(l));
    const blocked = lines.find((l) => l.msg === 'event loop blocked');
    assert.ok(blocked, 'should emit event loop blocked');
    assert.equal(blocked.suspects, undefined, 'no in-flight op in this window');
  } finally {
    fs.rmSync(dir, { recursive: true, force: true });
  }
});