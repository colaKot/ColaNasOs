#!/usr/bin/env node
'use strict';
/**
 * 实库副本写流程回归（在 `rust-realdata-sweep.js` 只读 225 GET 基础上补写路径）。
 *
 * 在真实用户数据库的**可丢弃副本**上启动 Rust 内核（不碰原库/原媒体目录），执行可自清理的 CRUD 流程并断言：
 *   1) 账号：create → update → disable → delete（按用户名在 GET /accounts/users 中核对出现/消失）；
 *   2) 照片：favorite(true→false 恢复) → 相册 create(带 itemIds) → update → delete；
 *   3) 音乐：favorite(true→false 恢复) → 歌单 create(带 trackIds) → rename → remove 曲目 → delete；
 *   4) 集成：webhook create → GET 列表可见 → remove → GET 列表消失。
 *
 * 用法：node tool/check/rust-realdata-write-sweep.js --data=<可丢弃数据副本> [--bin=<exe>] [--out=report.json]
 * 退出码：0 全部通过；1 有失败；2 参数/启动错误。
 */
const fs = require('node:fs');
const path = require('node:path');
const http = require('node:http');
const crypto = require('node:crypto');
const { spawn } = require('node:child_process');

const ROOT = path.resolve(__dirname, '..', '..');
const args = Object.fromEntries(process.argv.slice(2).map((a) => {
  const m = /^--([^=]+)=(.*)$/.exec(a);
  return m ? [m[1], m[2]] : [a.replace(/^--/, ''), '1'];
}));
const DATA = args.data || process.env.COLANAS_REALDATA_DIR;
if (!DATA || !fs.existsSync(path.join(DATA, 'colanas.sqlite'))) {
  console.error('missing --data=<dir containing disposable colanas.sqlite copy>');
  process.exit(2);
}
const BIN = args.bin || (fs.existsSync(path.join(ROOT, 'Rust', 'target', 'release', 'colanas-server_Rust.exe'))
  ? path.join(ROOT, 'Rust', 'target', 'release', 'colanas-server_Rust.exe')
  : path.join(ROOT, 'Rust', 'target', 'debug', 'colanas-server_Rust.exe'));
const OUT = args.out || path.join(ROOT, 'docs', 'design', 'rust-realdata-write-sweep.json');
const SECRET = 'realdata-sweep-secret';

function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_');
}
function makeToken(sub, scopes) {
  const now = Math.floor(Date.now() / 1000);
  const h = b64url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const b = b64url(JSON.stringify({ sub, scopes, iat: now, exp: now + 7200 }));
  const sig = b64url(crypto.createHmac('sha256', SECRET).update(`${h}.${b}`).digest());
  return `${h}.${b}.${sig}`;
}

function pickSamples() {
  const { DatabaseSync } = require('node:sqlite');
  const db = new DatabaseSync(path.join(DATA, 'colanas.sqlite'), { readOnly: true });
  const pick = (sql) => {
    try { const row = db.prepare(sql).get(); return row ? String(row.v) : undefined; } catch { return undefined; }
  };
  const out = {
    photoId: pick('select id as v from photo_items where coalesce(in_trash,0)=0 limit 1'),
    musicId: pick('select id as v from music_tracks limit 1'),
    sub: pick("select id as v from auth_users where disabled = 0 order by (scopes like '%\"*\"%') desc, last_login_at desc limit 1"),
  };
  db.close();
  return out;
}

function req(port, method, urlPath, token, payload) {
  return new Promise((resolve) => {
    const body = payload === undefined ? null : Buffer.from(JSON.stringify(payload));
    const headers = { authorization: 'Bearer ' + token };
    if (body) { headers['content-type'] = 'application/json'; headers['content-length'] = body.length; }
    const r = http.request({ host: '127.0.0.1', port, method, path: urlPath, headers }, (res) => {
      let text = '';
      res.on('data', (c) => { text += c; if (text.length > 2 * 1024 * 1024) text = text.slice(-1024 * 1024); });
      res.on('end', () => {
        let json; try { json = JSON.parse(text); } catch { json = null; }
        resolve({ status: res.statusCode, json, text: text.slice(0, 300) });
      });
    });
    r.on('error', (e) => resolve({ status: 0, json: null, text: e.message }));
    r.setTimeout(30000, () => r.destroy(new Error('timeout')));
    if (body) r.write(body);
    r.end();
  });
}

function extractId(json, keys = ['id', 'albumId', 'playlistId']) {
  const seen = new Set();
  const walk = (o, depth) => {
    if (!o || typeof o !== 'object' || depth > 4 || seen.has(o)) return undefined;
    seen.add(o);
    for (const k of keys) if (typeof o[k] === 'string' && o[k]) return o[k];
    for (const v of Object.values(o)) {
      const hit = walk(v, depth + 1);
      if (hit) return hit;
    }
    return undefined;
  };
  return walk(json, 0);
}

function listOf(json, keys) {
  const seen = new Set();
  const walk = (o, depth) => {
    if (!o || typeof o !== 'object' || depth > 4 || seen.has(o)) return undefined;
    seen.add(o);
    for (const k of keys) if (Array.isArray(o[k])) return o[k];
    for (const v of Object.values(o)) {
      const hit = walk(v, depth + 1);
      if (hit) return hit;
    }
    return undefined;
  };
  return walk(json, 0) || [];
}

const results = [];
function check(name, cond, detail) {
  const ok = !!cond;
  results.push({ name, ok, detail: typeof detail === 'string' ? detail : JSON.stringify(detail) });
  console.log(`${ok ? ' ok ' : 'FAIL'} ${name}${ok ? '' : ' :: ' + results[results.length - 1].detail}`);
  return ok;
}

(async () => {
  const samples = pickSamples();
  if (!samples.sub || !samples.photoId || !samples.musicId) throw new Error('missing samples: ' + JSON.stringify(samples));
  const token = makeToken(samples.sub, ['*']);
  const env = Object.assign({}, process.env, {
    COLANAS_DATA_DIR: DATA,
    PORT: '0',
    COLANAS_JWT_SECRET: SECRET,
    COLANAS_CONTRACTS_DIR: path.join(ROOT, 'contracts'),
    COLANAS_LOG_FILE: '0',
    LOG_LEVEL: 'warn',
    COLANAS_TASK_CONCURRENCY: '4',
    COLANAS_PHOTO_AI_DISABLED: '1',
    COLANAS_TTS_DISABLED: '1',
  });
  delete env.COLANAS_DEV_TOKEN;
  delete env.COLANAS_DEV_INSTANCE;
  delete env.COLANAS_KERNEL_TEMPLATE;
  const child = spawn(BIN, ['serve'], { cwd: ROOT, env, stdio: ['ignore', 'pipe', 'pipe'], windowsHide: true });
  let outBuf = '';
  let errBuf = '';
  const port = await new Promise((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error('kernel start timeout\n' + errBuf.slice(-2000))), 90000);
    child.stdout.on('data', (c) => {
      outBuf += String(c);
      const m = /^LISTENING (\d+)/m.exec(outBuf);
      if (m) { clearTimeout(timer); resolve(Number(m[1])); }
    });
    child.stderr.on('data', (c) => { errBuf += String(c); });
    child.on('exit', (code) => { clearTimeout(timer); reject(new Error('kernel exited early code=' + code + '\n' + errBuf.slice(-2000))); });
  });
  console.log(`[write-sweep] kernel pid=${child.pid} port=${port} binary=${path.basename(BIN)} sub=${samples.sub}`);
  const call = (method, p, payload) => req(port, method, p, token, payload);
  const stamp = Date.now().toString(36);

  // 1) 账号生命周期
  const uname = 'qa_write_' + stamp;
  let r = await call('POST', '/api/v1/accounts/users/create', { username: uname, password: 'QaPass!23456', scopes: ['read'], remark: 'qa-write' });
  check('accounts.create', r.status === 200, r.status + ' ' + r.text);
  let users = listOf((await call('GET', '/api/v1/accounts/users')).json, ['users', 'items', 'list']);
  const createdUser = users.find((u) => u && (u.username === uname));
  check('accounts.create.visible', !!createdUser, users.length);
  const uid = createdUser && (createdUser.id || createdUser.userId);
  if (uid) {
    r = await call('POST', '/api/v1/accounts/users/update', { id: uid, remark: 'qa-write-updated', phone: '10000000000' });
    check('accounts.update', r.status === 200, r.status + ' ' + r.text);
    r = await call('POST', '/api/v1/accounts/users/disable', { id: uid, disabled: true });
    check('accounts.disable', r.status === 200, r.status + ' ' + r.text);
    r = await call('POST', '/api/v1/accounts/users/delete', { id: uid });
    check('accounts.delete', r.status === 200, r.status + ' ' + r.text);
    users = listOf((await call('GET', '/api/v1/accounts/users')).json, ['users', 'items', 'list']);
    check('accounts.delete.gone', !users.some((u) => u && (u.username === uname || u.id === uid)), 'remaining=' + users.length);
  }

  // 2) 照片收藏 + 相册 CRUD
  r = await call('POST', '/api/v1/photo/favorite', { ids: [samples.photoId], favorite: true });
  check('photo.favorite.true', r.status === 200, r.status + ' ' + r.text);
  r = await call('POST', '/api/v1/photo/favorite', { ids: [samples.photoId], favorite: false });
  check('photo.favorite.false', r.status === 200, r.status + ' ' + r.text);

  const albumName = 'QA Write Album ' + stamp;
  r = await call('POST', '/api/v1/photo/albums', { name: albumName, itemIds: [samples.photoId] });
  check('photo.album.create', r.status === 200, r.status + ' ' + r.text);
  let albumId = extractId(r.json, ['albumId', 'id']);
  let albums = listOf((await call('GET', '/api/v1/photo/albums')).json, ['albums', 'items', 'list']);
  let album = albums.find((a) => a && a.name === albumName);
  check('photo.album.visible', !!album, 'albums=' + albums.length);
  if (!albumId && album) albumId = album.id || album.albumId;
  if (albumId) {
    const renamed = albumName + ' v2';
    r = await call('POST', '/api/v1/photo/albums/update', { albumId, name: renamed, description: 'qa write description' });
    check('photo.album.update', r.status === 200, r.status + ' ' + r.text);
    albums = listOf((await call('GET', '/api/v1/photo/albums')).json, ['albums', 'items', 'list']);
    check('photo.album.updated.visible', albums.some((a) => a && (a.name === renamed || a.id === albumId)), 'albums=' + albums.length);
    r = await call('POST', '/api/v1/photo/albums/delete', { albumId });
    check('photo.album.delete', r.status === 200, r.status + ' ' + r.text);
    albums = listOf((await call('GET', '/api/v1/photo/albums')).json, ['albums', 'items', 'list']);
    check('photo.album.delete.gone', !albums.some((a) => a && (a.id === albumId || a.name === renamed)), 'albums=' + albums.length);
  }

  // 3) 音乐收藏 + 歌单 CRUD
  r = await call('POST', '/api/v1/music/favorite', { id: samples.musicId, favorite: true });
  check('music.favorite.true', r.status === 200, r.status + ' ' + r.text);
  r = await call('POST', '/api/v1/music/favorite', { id: samples.musicId, favorite: false });
  check('music.favorite.false', r.status === 200, r.status + ' ' + r.text);

  const plName = 'QA Write Playlist ' + stamp;
  r = await call('POST', '/api/v1/music/playlists', { name: plName, trackIds: [samples.musicId] });
  check('music.playlist.create', r.status === 200, r.status + ' ' + r.text);
  let playlistId = extractId(r.json, ['playlistId', 'id']);
  let pls = listOf((await call('GET', '/api/v1/music/playlists')).json, ['playlists', 'items', 'list']);
  let pl = pls.find((p) => p && p.name === plName);
  check('music.playlist.visible', !!pl, 'playlists=' + pls.length);
  if (!playlistId && pl) playlistId = pl.id || pl.playlistId;
  if (playlistId) {
    const plRenamed = plName + ' v2';
    r = await call('POST', '/api/v1/music/playlists/rename', { playlistId, name: plRenamed });
    check('music.playlist.rename', r.status === 200, r.status + ' ' + r.text);
    r = await call('POST', '/api/v1/music/playlists/remove', { playlistId, trackIds: [samples.musicId] });
    check('music.playlist.removeTrack', r.status === 200, r.status + ' ' + r.text);
    r = await call('POST', '/api/v1/music/playlists/delete', { playlistId });
    check('music.playlist.delete', r.status === 200, r.status + ' ' + r.text);
    pls = listOf((await call('GET', '/api/v1/music/playlists')).json, ['playlists', 'items', 'list']);
    check('music.playlist.delete.gone', !pls.some((p) => p && (p.id === playlistId || p.name === plRenamed)), 'playlists=' + pls.length);
  }

  // 4) 集成 webhook CRUD
  const hookUrl = 'https://example.invalid/hook/qa-write-' + stamp;
  r = await call('POST', '/api/v1/integration/webhooks', { url: hookUrl, events: ['*'], secret: 'qa-secret-12345' });
  check('webhook.create', r.status === 200, r.status + ' ' + r.text);
  let hookId = extractId(r.json, ['id']);
  let hooks = listOf((await call('GET', '/api/v1/integration/webhooks')).json, ['webhooks', 'items', 'list']);
  let hook = hooks.find((h) => h && (h.url === hookUrl || h.id === hookId));
  check('webhook.visible', !!hook, 'webhooks=' + hooks.length);
  if (!hookId && hook) hookId = hook.id;
  if (hookId) {
    r = await call('POST', '/api/v1/integration/webhooks/remove', { id: hookId });
    check('webhook.remove', r.status === 200, r.status + ' ' + r.text);
    hooks = listOf((await call('GET', '/api/v1/integration/webhooks')).json, ['webhooks', 'items', 'list']);
    check('webhook.remove.gone', !hooks.some((h) => h && h.id === hookId), 'webhooks=' + hooks.length);
  }

  try { child.kill(); } catch { /* ignore */ }
  const failed = results.filter((x) => !x.ok);
  const summary = {
    at: new Date().toISOString(),
    binary: BIN,
    dataDir: DATA,
    sub: samples.sub,
    total: results.length,
    passed: results.length - failed.length,
    failed: failed.length,
  };
  fs.mkdirSync(path.dirname(OUT), { recursive: true });
  fs.writeFileSync(OUT, JSON.stringify({ summary, failures: failed, results }, null, 2));
  console.log(`[write-sweep] total=${summary.total} passed=${summary.passed} failed=${summary.failed}`);
  console.log(`[write-sweep] report ${OUT}`);
  process.exit(failed.length ? 1 : 0);
})().catch((e) => {
  console.error('[write-sweep] fatal:', e && e.stack ? e.stack : e);
  try { fs.writeFileSync(OUT, JSON.stringify({ error: String(e && e.message || e) }, null, 2)); } catch { /* ignore */ }
  process.exit(2);
});