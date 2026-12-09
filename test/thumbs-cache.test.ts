import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { after, describe } from 'node:test';
import {
  clearThumbs,
  readThumbsSettings,
  thumbsStats,
  writeThumbsSettings,
} from '../src/modules/files/thumbs-cache';
import { thumbsCachePayload } from '../src/modules/photo/routes/thumbs-cache';
import type { KernelApi } from '../kernel/types';

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-thumbs-'));
const altDir = path.join(dataDir, 'other-disk', 'thumbs');

/** 只用到 paths.dataDir，缩略图配置本身不碰数据库 */
const k = { paths: { dataDir } } as unknown as KernelApi;

after(() => {
  fs.rmSync(dataDir, { recursive: true, force: true });
});

describe('缩略图缓存配置', () => {
  test('默认：数据目录下的 thumbs，并发 8，配额 2GB', () => {
    const s = readThumbsSettings(k);
    assert.equal(s.dir, path.join(dataDir, 'thumbs'));
    assert.equal(s.customDir, '');
    assert.equal(s.concurrency, 8);
    assert.equal(s.maxBytes, 2 * 1024 * 1024 * 1024);
    assert.ok(fs.existsSync(s.dir));
  });

  test('改目录后立即生效，并且会自动建目录', () => {
    const s = writeThumbsSettings(k, { dir: altDir, concurrency: 12, maxBytes: 1024 });
    assert.equal(s.dir, path.resolve(altDir));
    assert.equal(s.concurrency, 12);
    assert.equal(s.maxBytes, 1024);
    assert.ok(fs.existsSync(altDir));
    // 读回来一致（走的是配置文件，不是内存）
    const again = readThumbsSettings(k);
    assert.equal(again.dir, path.resolve(altDir));
    assert.equal(again.concurrency, 12);
  });

  test('传空字符串恢复默认目录', () => {
    const s = writeThumbsSettings(k, { dir: '' });
    assert.equal(s.dir, path.join(dataDir, 'thumbs'));
    assert.equal(s.customDir, '');
  });

  test('相对路径被拒绝（不能悄悄落到进程 cwd 里）', () => {
    assert.throws(() => writeThumbsSettings(k, { dir: 'thumbs-relative' }), /绝对路径/);
  });

  test('并发夹到 1~16，配额不允许负数', () => {
    assert.equal(writeThumbsSettings(k, { concurrency: 99 }).concurrency, 16);
    assert.equal(writeThumbsSettings(k, { concurrency: 0 }).concurrency, 1);
    assert.equal(writeThumbsSettings(k, { maxBytes: -5 }).maxBytes, 2 * 1024 * 1024 * 1024);
  });

  test('统计与清空：只删文件，目录本身留着', () => {
    const s = readThumbsSettings(k);
    fs.writeFileSync(path.join(s.dir, 'a.jpg'), Buffer.alloc(100));
    fs.writeFileSync(path.join(s.dir, 'b.jpg'), Buffer.alloc(50));
    assert.deepEqual(thumbsStats(s.dir), { files: 2, bytes: 150 });

    const freed = clearThumbs(s.dir);
    assert.equal(freed.files, 2);
    assert.equal(freed.bytes, 150);
    assert.ok(fs.existsSync(s.dir), '目录要保留，用户可能就指着这个路径');
    assert.deepEqual(thumbsStats(s.dir), { files: 0, bytes: 0 });
  });

  test('接口视图：非管理员拿不到目录，只给占用', () => {
    const admin = thumbsCachePayload(k, true);
    assert.equal(admin.canManage, true);
    assert.equal(admin.dir, path.join(dataDir, 'thumbs'));
    assert.equal(admin.defaultDir, path.join(dataDir, 'thumbs'));

    const guest = thumbsCachePayload(k, false);
    assert.equal(guest.canManage, false);
    assert.equal(guest.dir, '');
    assert.equal(guest.customDir, '');
    assert.equal(guest.defaultDir, '');
    // 并发 / 配额 / 占用是只读展示，照常下发
    assert.equal(guest.concurrency, admin.concurrency);
    assert.equal(guest.maxBytes, admin.maxBytes);
    assert.deepEqual({ files: guest.files, bytes: guest.bytes }, {
      files: admin.files,
      bytes: admin.bytes,
    });
    assert.equal(JSON.stringify(guest).includes(dataDir), false, '路径不能出现在响应里');
  });
});
