import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { after, describe } from 'node:test';
import { ensureEmbeddedFile } from '../src/modules/video/embedded-subs';
import type { KernelApi } from '../kernel/types';

const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-emb-subs-'));
after(() => {
  fs.rmSync(dataDir, { recursive: true, force: true });
});

const SRT = '1\n00:00:00,500 --> 00:00:02,500\nembedded smoke\n';

function fakeKernel(extract: (src: string, index: number, dst: string) => Promise<void>): KernelApi {
  return {
    paths: { dataDir },
    media: {
      available: () => true,
      subtitleTracks: async () => [
        { index: 0, lang: 'chi', codec: 'subrip', text: true },
      ],
      extractSubtitle: extract,
    },
  } as unknown as KernelApi;
}

describe('内嵌字幕抽取', () => {
  test('并发请求共享同一次抽取，只启动一次 ffmpeg', async () => {
    const src = path.join(dataDir, 'movie-a.mkv');
    fs.writeFileSync(src, 'x');
    let calls = 0;
    const k = fakeKernel(async (_src, _index, dst) => {
      calls += 1;
      await new Promise((r) => setTimeout(r, 30));
      fs.writeFileSync(dst, SRT, 'utf8');
    });

    const [a, b, c] = await Promise.all([
      ensureEmbeddedFile(k, src, 1, 0),
      ensureEmbeddedFile(k, src, 1, 0),
      ensureEmbeddedFile(k, src, 1, 0),
    ]);
    assert.equal(calls, 1);
    assert.ok(a);
    assert.equal(a, b);
    assert.equal(b, c);
    assert.equal(fs.readFileSync(a!, 'utf8'), SRT);
    // 缓存命中后不再抽
    assert.equal(await ensureEmbeddedFile(k, src, 1, 0), a);
    assert.equal(calls, 1);
  });

  test('失败不留下 0 字节缓存或临时文件，下次请求可以重试成功', async () => {
    const src = path.join(dataDir, 'movie-b.mkv');
    fs.writeFileSync(src, 'x');
    let calls = 0;
    const k = fakeKernel(async (_src, _index, dst) => {
      calls += 1;
      // 模拟 ffmpeg 已经打开输出但超时被杀：留下 0 字节临时文件
      fs.writeFileSync(dst, '', 'utf8');
      if (calls === 1) throw new Error('timeout');
      fs.writeFileSync(dst, SRT, 'utf8');
    });

    const first = await ensureEmbeddedFile(k, src, 1, 0);
    assert.equal(first, null);
    const cacheDir = path.join(dataDir, 'subtitles');
    const leftovers = fs.existsSync(cacheDir) ? fs.readdirSync(cacheDir) : [];
    assert.equal(leftovers.filter((n) => n.includes('.tmp')).length, 0);
    assert.equal(
      leftovers.filter((n) => fs.statSync(path.join(cacheDir, n)).size === 0).length,
      0,
    );

    const second = await ensureEmbeddedFile(k, src, 1, 0);
    assert.ok(second);
    assert.equal(calls, 2);
    assert.equal(fs.readFileSync(second!, 'utf8'), SRT);
  });
});