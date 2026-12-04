import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test from 'node:test';
import { filesRoot } from '../src/modules/files/fs-root';
import { buildPlan, inScope } from '../src/modules/sync/plan';
import { remoteRules, scanRemotePreview } from '../src/modules/sync/util';

/**
 * 下载侧（远端）过滤的回归测试。
 *
 * 背景：上传与下载原先共用一份 include/exclude，导致「本地想排除 dist、
 * 下载想保留 dist」这类需求根本表达不出来 —— 改了上传就把下载一起改了。
 * 现在任务里另存一份远端规则，留空时回落到本地那份（老任务行为不变）。
 */

const tmp = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-sync-preview-'));
test.after(() => fs.rmSync(tmp, { recursive: true, force: true }));

function task(local: string[], remote: string[] = []) {
  return {
    include_json: JSON.stringify([]),
    exclude_json: JSON.stringify(local),
    include_remote_json: JSON.stringify([]),
    exclude_remote_json: JSON.stringify(remote),
  };
}

test('远端规则留空时沿用本地那份', () => {
  const rules = remoteRules(task(['dist/', '*.log']));
  assert.deepEqual(rules.exclude, ['dist/', '*.log']);
});

test('写了远端规则就只用远端那份（各管一边）', () => {
  const rules = remoteRules(task(['dist/'], ['@eaDir/']));
  assert.deepEqual(rules.exclude, ['@eaDir/']);
});

test('远端预览只统计会被远端规则排除的文件', async () => {
  fs.writeFileSync(path.join(tmp, 'a.txt'), 'x'.repeat(10));
  fs.writeFileSync(path.join(tmp, 'b.log'), 'y'.repeat(20));
  fs.mkdirSync(path.join(tmp, 'dist'), { recursive: true });
  fs.writeFileSync(path.join(tmp, 'dist', 'c.js'), 'z'.repeat(30));

  const stats = await scanRemotePreview(filesRoot(), tmp, [], ['dist/', '*.log']);
  assert.equal(stats.totalFiles, 3);
  assert.equal(stats.files, 2);
  assert.equal(stats.bytes, 50);
  assert.equal(stats.truncated, false);

  // 只排 *.log 时 dist 里的文件要算在「会同步」里
  const onlyLog = await scanRemotePreview(filesRoot(), tmp, [], ['*.log']);
  assert.equal(onlyLog.files, 1);
  assert.equal(onlyLog.bytes, 20);
});

test('被另一端排除的路径不会被反方向搬运', () => {
  const local = [{ path: 'dist/a.js', size: 10, mtimeMs: 1 }];
  // 远端排除 dist/：本地这份 dist 不该再被当成新文件传上去
  const plan = buildPlan(local, [], [], 'bidirectional', {
    deleteExtra: false,
    inRemoteScope: (p) => inScope(p, [], ['dist/']),
    inLocalScope: (p) => inScope(p, [], []),
  });
  assert.equal(plan.stats.upload, 0);
  assert.equal(plan.actions[0].kind, 'skip');
  assert.equal(plan.actions[0].reason, 'outOfRemoteScope');

  // 远端有、本地排除 docs/：不该往本地拉回来
  const remoteOnly = [{ path: 'docs/b.md', size: 20, mtimeMs: 2 }];
  const plan2 = buildPlan([], [], remoteOnly, 'bidirectional', {
    deleteExtra: false,
    inRemoteScope: (p) => inScope(p, [], []),
    inLocalScope: (p) => inScope(p, [], ['docs/']),
  });
  assert.equal(plan2.stats.download, 0);
  assert.equal(plan2.actions[0].reason, 'outOfLocalScope');
});
