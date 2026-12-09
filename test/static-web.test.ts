import assert from 'node:assert/strict';
import fs from 'node:fs';
import os from 'node:os';
import path from 'node:path';
import test, { after, describe } from 'node:test';
import zlib from 'node:zlib';
import Fastify, { type FastifyInstance } from 'fastify';
import { registerWebUi } from '../kernel/static-web';

const BUILD = 'abc123def456';
const KIT = 'aabbccdd';
const MAIN_JS = 'console.log(1);';

/** 造一份最小 Web 产物 + 构建戳，直接用 inject 打请求，不开端口。 */
function fixture(): { dir: string; app: FastifyInstance } {
  const dir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-web-'));
  const write = (rel: string, body: string): void => {
    const p = path.join(dir, rel);
    fs.mkdirSync(path.dirname(p), { recursive: true });
    fs.writeFileSync(p, body);
  };
  write('index.html', '<html>index</html>');
  write('main.dart.js', MAIN_JS);
  // 预压缩产物（`tool/stamp-web.js` 构建后生成）：内核只做「查文件 + 选编码」
  fs.writeFileSync(path.join(dir, 'main.dart.js.br'), zlib.brotliCompressSync(Buffer.from(MAIN_JS)));
  fs.writeFileSync(path.join(dir, 'main.dart.js.gz'), zlib.gzipSync(Buffer.from(MAIN_JS)));
  write('canvaskit/canvaskit.js', 'kit');
  write('assets/app.json', '{}');
  write('build-stamp.json', JSON.stringify({ buildId: BUILD, canvaskit: KIT }));

  const app = Fastify({ logger: false });
  registerWebUi(app, dir);
  return { dir, app };
}

const { dir, app } = fixture();
after(async () => {
  await app.close();
  fs.rmSync(dir, { recursive: true, force: true });
});

const get = (url: string, headers?: Record<string, string>) =>
  app.inject({ method: 'GET', url, headers });

describe('static-web · 缓存策略', () => {
  test('入口 index.html 永远 no-store', async () => {
    for (const url of ['/', '/files']) {
      const r = await get(url);
      assert.equal(r.statusCode, 200);
      assert.equal(r.headers['cache-control'], 'no-store');
      assert.equal(r.body, '<html>index</html>');
    }
  });

  test('普通资源 no-cache，但带 ETag / Last-Modified / Content-Length', async () => {
    const r = await get('/main.dart.js');
    assert.equal(r.statusCode, 200);
    assert.equal(r.headers['cache-control'], 'no-cache');
    assert.match(String(r.headers.etag), /^W\/"[0-9a-f]+-[0-9a-f]+"$/);
    assert.ok(r.headers['last-modified']);
    assert.equal(r.headers['content-length'], String(Buffer.byteLength('console.log(1);')));
  });

  test('If-None-Match 命中回 304（空 body）', async () => {
    const first = await get('/main.dart.js');
    const r = await get('/main.dart.js', { 'if-none-match': String(first.headers.etag) });
    assert.equal(r.statusCode, 304);
    assert.equal(r.body, '');
    assert.equal(r.headers['cache-control'], 'no-cache');
  });

  test('If-None-Match 列表 / 弱标签也能命中', async () => {
    const first = await get('/main.dart.js');
    const etag = String(first.headers.etag);
    const r = await get('/main.dart.js', {
      'if-none-match': `W/"nope", ${etag.replace(/^W\//, '')}`,
    });
    assert.equal(r.statusCode, 304);
  });

  test('If-Modified-Since 命中回 304', async () => {
    const first = await get('/main.dart.js');
    const lm = String(first.headers['last-modified']);
    assert.equal((await get('/main.dart.js', { 'if-modified-since': lm })).statusCode, 304);
    const old = new Date(Date.parse(lm) - 60_000).toUTCString();
    assert.equal((await get('/main.dart.js', { 'if-modified-since': old })).statusCode, 200);
  });

  test('?v=<当前构建号> 给 immutable；旧构建号退回 no-cache', async () => {
    const ok = await get(`/main.dart.js?v=${BUILD}`);
    assert.equal(ok.headers['cache-control'], 'public, max-age=31536000, immutable');
    assert.equal(ok.body, 'console.log(1);');

    const stale = await get('/main.dart.js?v=000000000000');
    assert.equal(stale.statusCode, 200);
    assert.equal(stale.headers['cache-control'], 'no-cache');
  });

  test('/canvaskit/<wasm 哈希>/ 映射到 canvaskit/，哈希对上才 immutable', async () => {
    const ok = await get(`/canvaskit/${KIT}/canvaskit.js`);
    assert.equal(ok.statusCode, 200);
    assert.equal(ok.body, 'kit');
    assert.equal(ok.headers['cache-control'], 'public, max-age=31536000, immutable');

    const stale = await get('/canvaskit/deadbeef/canvaskit.js');
    assert.equal(stale.statusCode, 200);
    assert.equal(stale.headers['cache-control'], 'no-cache');
  });

  test('/v/<构建号>/ 前缀映射，构建号对上才 immutable', async () => {
    const ok = await get(`/v/${BUILD}/assets/app.json`);
    assert.equal(ok.headers['cache-control'], 'public, max-age=31536000, immutable');
    assert.equal(ok.body, '{}');

    const stale = await get('/v/ffffffffffff/assets/app.json');
    assert.equal(stale.statusCode, 200);
    assert.equal(stale.headers['cache-control'], 'no-cache');
  });

  test('缺扩展名的资源缺失 → 404（不能拿 HTML 顶替）', async () => {
    const r = await get('/nope.js');
    assert.equal(r.statusCode, 404);
  });

  test('HEAD 只要头，不返回 body', async () => {
    const r = await app.inject({ method: 'HEAD', url: '/main.dart.js' });
    assert.equal(r.statusCode, 200);
    assert.equal(r.body, '');
    assert.equal(r.headers['content-length'], String(Buffer.byteLength('console.log(1);')));
  });

  test('/api/** 的未匹配仍回 JSON 404（不被静态兜底吃掉）', async () => {
    const r = await get('/api/not-exist');
    assert.equal(r.statusCode, 404);
    assert.equal(JSON.parse(r.body).statusCode, 404);
  });

  test('带 br 的请求发预压体：content-encoding / vary / content-length 都对', async () => {
    const raw = Buffer.byteLength(MAIN_JS);
    const r = await get('/main.dart.js', { 'accept-encoding': 'gzip, deflate, br' });
    assert.equal(r.statusCode, 200);
    assert.equal(r.headers['content-encoding'], 'br');
    assert.equal(r.headers.vary, 'accept-encoding');
    assert.notEqual(Number(r.headers['content-length']), raw);
    // Fastify inject 不解压，body 是压缩字节
    assert.equal(zlib.brotliDecompressSync(r.rawPayload).toString(), MAIN_JS);
  });

  test('只接受 gzip 时发 .gz；br 被 q=0 拒绝也退回 gzip', async () => {
    const a = await get('/main.dart.js', { 'accept-encoding': 'gzip' });
    assert.equal(a.headers['content-encoding'], 'gzip');
    assert.equal(zlib.gunzipSync(a.rawPayload).toString(), MAIN_JS);

    const b = await get('/main.dart.js', { 'accept-encoding': 'br;q=0, gzip' });
    assert.equal(b.headers['content-encoding'], 'gzip');
  });

  test('没有预压文件时退回原文（旧产物不报错）', async () => {
    const r = await get('/canvaskit/canvaskit.js', { 'accept-encoding': 'br' });
    assert.equal(r.statusCode, 200);
    assert.equal(r.headers['content-encoding'], undefined);
    assert.equal(r.body, 'kit');
  });

  test('压缩编码的 ETag 与原文不同，各自 304 命中', async () => {
    const plain = await get('/main.dart.js');
    const br = await get('/main.dart.js', { 'accept-encoding': 'br' });
    assert.notEqual(plain.headers.etag, br.headers.etag);
    const r = await get('/main.dart.js', {
      'accept-encoding': 'br',
      'if-none-match': String(br.headers.etag),
    });
    assert.equal(r.statusCode, 304);
  });
});
