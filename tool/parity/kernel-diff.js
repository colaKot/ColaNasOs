#!/usr/bin/env node
/**
 * 内核 + files 域对照（P0-T3/P1/P2a-T1 验收）：
 *   ts 后端：startKernel({ dataDir, port: 0, listen: false }) → app.inject
 *   rust 后端：spawn Rust/target/{debug,release}/colanas-server.exe（PORT=0 → 读 stdout `LISTENING <port>`）→ fetch
 *
 * 同一批请求打两套内核（各自独立的 dataDir 与 COLANAS_FILES_ROOT，内容一致的文件夹具、固定 mtime），
 * 归一化易变字段（traceId / pid / token / sessionId / 批次名 / taskId / 文件根路径）后逐字段比对：
 *   status、content-type、响应体（JSON 语义相等 / 文本逐字节）、可选响应头（spec.checkHeaders）
 *
 * 用法：
 *   node tool/parity/kernel-diff.js [--rust-bin=PATH] [--verbose]
 */
'use strict';

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const crypto = require('node:crypto');
const { spawn, spawnSync } = require('node:child_process');

const root = path.join(__dirname, '..', '..');

// TS 后端需要 Electron 运行时（better-sqlite3 是 Electron ABI）
if (!process.versions.electron) {
  const exe = path.join(root, 'node_modules', 'electron', 'dist', process.platform === 'win32' ? 'electron.exe' : 'electron');
  if (!fs.existsSync(exe)) {
    console.error('[FATAL] electron not found; run npm install');
    process.exit(2);
  }
  const r = spawnSync(exe, [__filename, ...process.argv.slice(2)], {
    stdio: 'inherit',
    env: Object.assign({}, process.env, { ELECTRON_RUN_AS_NODE: '1' }),
  });
  process.exit(typeof r.status === 'number' ? r.status : 1);
}

const SECRET = 'test-secret-0123456789abcdef';
const TEMPLATE = path.join(os.tmpdir(), 'colanas-kernel-template', '0ac056b5acba5f6e');
const WEB_DIR = path.join(root, 'apps', 'colanas_os', 'build', 'web');

// files 域夹具：固定 mtime（整秒，避免 ETag 十六进制取整差异）
const FIXED_MTIME = new Date('2026-01-02T03:04:05.000Z');
const SYNC_FIXED_MS = FIXED_MTIME.getTime();
const RSS_XML_A = `<?xml version="1.0"?>
<rss version="2.0"><channel>
<title>测试源 A &amp; 剧集</title>
<link>https://example.com/rss</link>
<item>
  <title><![CDATA[Show S01E01 1080p &amp; 4K]]></title>
  <link>https://example.com/post/1</link>
  <guid>g-1</guid>
  <pubDate>Mon, 02 Jan 2026 03:04:05 GMT</pubDate>
  <description><![CDATA[<p>简介 <b>一</b>&#39;quoted&#39;</p>]]></description>
</item>
<item>
  <title>Movie 2024 720p</title>
  <link>https://example.com/dl/2.torrent</link>
  <guid>g-2</guid>
  <pubDate>2026-01-03T04:05:06Z</pubDate>
  <description>Plain &lt;b&gt;text&lt;/b&gt;</description>
  <enclosure url="https://example.com/torrent/2?token=a&amp;b=c" length="123456" type="application/x-bittorrent"/>
</item>
<item>
  <title>No Link Item</title>
  <pubDate>not a date</pubDate>
</item>
<item>
  <title>Magnet Item S02E03</title>
  <guid>g-4</guid>
  <link>magnet:?xt=urn:btih:abc123</link>
</item>
</channel></rss>`;
const RSS_XML_B = `<?xml version="1.0"?><rss><channel><title>B</title>
<item><title><![CDATA[Show S01E01 1080p &amp; 4K]]></title><guid>g-1</guid><link>https://example.com/post/1</link><enclosure url="https://example.com/torrent/1" length="99"/></item>
<item><title>New Episode S01E02</title><guid>g-5</guid><link>https://example.com/post/5</link><pubDate>2026-01-04T00:00:00Z</pubDate></item>
</channel></rss>`;
const RSS_XML_C = `<rss><channel><title>C</title><item><title>C Item</title><guid>c-1</guid><link>https://example.com/c</link><pubDate>2026-01-05T00:00:00Z</pubDate></item></channel></rss>`;
const TMDB_MOCK = 'http://127.0.0.1:45917/tmdb';
const TMDB_IMG = 'http://127.0.0.1:45917/tmdbimg';
const TMDB_BAD = 'http://127.0.0.1:45917/tmdb500';
function busyWait(ms) {
  const end = Date.now() + ms;
  while (Date.now() < end) { /* busy wait */ }
}

const PNG_1X1 = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);
const SHA_HELLOWORLD = crypto.createHash('sha256').update('helloworld').digest('hex');
const ETAG_A_TXT = `"b-${Math.floor(FIXED_MTIME.getTime()).toString(16)}"`;

let tsFilesDir = '';
let rsFilesDir = '';
let tsDataDir = '';
let rsDataDir = '';

function b64url(buf) {
  return Buffer.from(buf).toString('base64').replace(/=/g, '').replace(/\+/g, '-').replace(/\//g, '_');
}

function makeToken(scopes, sub = 'u1') {
  const now = Math.floor(Date.now() / 1000);
  const header = b64url(JSON.stringify({ alg: 'HS256', typ: 'JWT' }));
  const body = b64url(JSON.stringify({ sub, scopes, iat: now, exp: now + 3600 }));
  const sig = b64url(crypto.createHmac('sha256', SECRET).update(`${header}.${body}`).digest());
  return `${header}.${body}.${sig}`;
}

const tokTasksRead = makeToken(['tasks:read']);
const tokTasksWrite = makeToken(['tasks:write']);
const tokEventsRead = makeToken(['events:read']);
const tokFilesRead = makeToken(['files:read']);
const tokAdmin = makeToken(['*'], 'admin');
const A = 'Bearer ' + tokAdmin;
const FR = 'Bearer ' + tokFilesRead;
const SW = 'Bearer ' + makeToken(['system:write']);
const PHOTO_R = 'Bearer ' + makeToken(['photo:read']);
const PHOTO_W = 'Bearer ' + makeToken(['photo:write']);
const GROW_R = 'Bearer ' + makeToken(['photo:read'], 'ug');
const GROW_W = 'Bearer ' + makeToken(['photo:write'], 'ug');
const MEM_R = 'Bearer ' + makeToken(['photo:read'], 'um');
const MEM_W = 'Bearer ' + makeToken(['photo:write'], 'um');
const MEMD_R = 'Bearer ' + makeToken(['photo:read'], 'un');
const JRN_R = 'Bearer ' + makeToken(['photo:read'], 'uj');
const JRN_W = 'Bearer ' + makeToken(['photo:write'], 'uj');
const FACE_R = 'Bearer ' + makeToken(['photo:read'], 'uf');
const FACE_W = 'Bearer ' + makeToken(['photo:write'], 'uf');
const MEM_T_A = kdLocalSec(2, 10, 0);
const MEM_D_A = kdYmdLocal(MEM_T_A);
const MEM_T_B = kdLocalSec(10, 11, 0);
const MEM_D_B = kdYmdLocal(MEM_T_B);
const MEM_T_C = kdLocalSec(20, 9, 30);
const MEM_D_C = kdYmdLocal(MEM_T_C);
const MEM_T_D = kdLocalSec(30, 9, 0);
const MEM_D_D = kdYmdLocal(MEM_T_D);
const MEM_T_E = kdLocalSec(400, 9, 0);
const MEM_D_E = kdYmdLocal(MEM_T_E);
const MEM_DAY_B_BODY = JSON.stringify({ date: MEM_D_B, note: '带宝宝去公园' });
const JRN_T0 = kdLocalSec(6, 9, 0);
const JRN_T2 = JRN_T0 + 10 * 86400;
const JRN_SPLIT_AT = JRN_T0 + 4 * 3600 + 1800;
const BACKUP_CONTENT = 'backup-content-a';
const BACKUP_MD5 = crypto.createHash('md5').update(BACKUP_CONTENT).digest('hex');
const DEAD_X_MD5 = crypto.createHash('md5').update('dead-x').digest('hex');
const BACKUP_ANY_MD5 = 'a'.repeat(32);
const CAP_ONE_MD5 = crypto.createHash('md5').update('cap-one-image').digest('hex');
const CAP_TWO_MD5 = crypto.createHash('md5').update('cap-two-image').digest('hex');
const CAP_OLD_MD5 = crypto.createHash('md5').update('cap-old-image').digest('hex');
const CAP_VID_MD5 = crypto.createHash('md5').update('cap-video-file').digest('hex');
const JSON_CT = 'application/json';

/** 把两套文件根里 `.colanas-trash/<时间戳批次>` 统一改名为 B1、B2…（便于对照批次名） */
/** 往两套 dataDir 的 logs/ 写同一份日志夹具（pino JSON 行 + 纯文本行 + 轮转文件），测试 /system/logs */
function writeLogFixtures() {
  const lines = [
    JSON.stringify({ level: 30, time: 1767323045000, msg: 'first info line' }),
    JSON.stringify({ level: 40, time: 1767323046000, msg: 'warn line' }),
    JSON.stringify({ level: 50, time: 1767323047000, msg: 'error line' }),
    'plain text line',
    JSON.stringify({ level: 30, time: 1767323048000, msg: 'last line' }),
  ];
  for (const dir of [tsDataDir, rsDataDir]) {
    const logs = path.join(dir, 'logs');
    fs.mkdirSync(logs, { recursive: true });
    const f = path.join(logs, 'kernel.log');
    fs.writeFileSync(f, lines.join('\n') + '\n');
    fs.utimesSync(f, FIXED_MTIME, FIXED_MTIME);
    const rot = path.join(logs, 'kernel.log.1');
    fs.writeFileSync(rot, JSON.stringify({ level: 40, time: 1767323000000, msg: 'rotated warn' }) + '\n');
    fs.utimesSync(rot, FIXED_MTIME, FIXED_MTIME);
    fs.writeFileSync(path.join(logs, 'other.log'), 'secret\n');
  }
}
/** 往两套 dataDir 写 update 夹具：cache/assets（150 字节 3 文件，固定 mtime）+ inbox/pkg1（离线包目录）+ inbox/notpkg（非离线包） */
function writeUpdateFixtures() {
  for (const dir of [tsDataDir, rsDataDir]) {
    const u = path.join(dir, 'update');
    const cache = path.join(u, 'cache');
    const assets = path.join(u, 'assets');
    fs.mkdirSync(path.join(cache, 'sub'), { recursive: true });
    fs.mkdirSync(assets, { recursive: true });
    const w = (f, content) => {
      fs.writeFileSync(f, content);
      fs.utimesSync(f, FIXED_MTIME, FIXED_MTIME);
    };
    w(path.join(cache, 'a.bin'), Buffer.alloc(60, 0x61));
    w(path.join(cache, 'sub', 'b.bin'), Buffer.alloc(40, 0x62));
    w(path.join(assets, 'c.bin'), Buffer.alloc(50, 0x63));
    const inbox = path.join(u, 'inbox', 'pkg1');
    fs.mkdirSync(path.join(inbox, 'web'), { recursive: true });
    w(path.join(inbox, 'update.json'), '{"version":7}');
    w(path.join(inbox, 'web', 'app.js'), 'console.log(1);');
    fs.utimesSync(path.join(inbox, 'web'), FIXED_MTIME, FIXED_MTIME);
    fs.utimesSync(inbox, FIXED_MTIME, FIXED_MTIME);
    fs.mkdirSync(path.join(u, 'inbox', 'notpkg'), { recursive: true });
  }
}
/** 资产/本地分发夹具：assets/<sha16>-app.bin（200B 序号字节）、local-apk/test.apk（300×0x64）、local/update.json、local/pkg/app.zip（150×0x7a） */
const UPDATE_APK_BUF = Buffer.alloc(300, 0x64);
const UPDATE_APK_SHA = require('crypto').createHash('sha256').update(UPDATE_APK_BUF).digest('hex');
function writeAssetFixtures() {
  for (const dir of [tsDataDir, rsDataDir]) {
    const u = path.join(dir, 'update');
    const assets = path.join(u, 'assets');
    fs.mkdirSync(assets, { recursive: true });
    const buf = Buffer.alloc(200);
    for (let i = 0; i < 200; i++) buf[i] = i & 0xff;
    fs.writeFileSync(path.join(assets, '0123456789abcdef-app.bin'), buf);
    const apkDir = path.join(u, 'local-apk');
    fs.mkdirSync(apkDir, { recursive: true });
    fs.writeFileSync(path.join(apkDir, 'test.apk'), UPDATE_APK_BUF);
    const local = path.join(u, 'local');
    fs.mkdirSync(path.join(local, 'pkg'), { recursive: true });
    fs.writeFileSync(path.join(local, 'update.json'), '{"version":1}');
    fs.writeFileSync(path.join(local, 'pkg', 'app.zip'), Buffer.alloc(150, 0x7a));
  }
}
/** 版本目录夹具：D007、D009（含 version.json）+ current.json 指向 D009 + 杂项 notaversion/ 与文件 D010.txt（应被忽略） */
function writeVersionFixtures() {
  for (const dir of [tsDataDir, rsDataDir]) {
    const v = path.join(dir, 'versions');
    fs.mkdirSync(path.join(v, 'D007'), { recursive: true });
    fs.mkdirSync(path.join(v, 'D009'), { recursive: true });
    fs.writeFileSync(path.join(v, 'D007', 'version.json'), JSON.stringify({ semver: '0.0.7', version: 7 }));
    fs.writeFileSync(path.join(v, 'D009', 'version.json'), JSON.stringify({ semver: '0.0.9', version: 9 }));
    fs.writeFileSync(path.join(v, 'current.json'), JSON.stringify({ id: 'D009', at: 1700000000000 }));
    fs.mkdirSync(path.join(v, 'notaversion'), { recursive: true });
    fs.writeFileSync(path.join(v, 'D010.txt'), 'x');
    fs.writeFileSync(path.join(v, 'D011'), 'not a dir');
  }
}
/** 只留 D007 一个版本，让 rollback 进入「没有可回滚的历史版本」分支 */
function breakVersions() {
  for (const dir of [tsDataDir, rsDataDir]) {
    const v = path.join(dir, 'versions');
    fs.rmSync(path.join(v, 'D009'), { recursive: true, force: true });
    fs.writeFileSync(path.join(v, 'current.json'), JSON.stringify({ id: 'D007', at: 1700000000000 }));
  }
}
// ---------------------------------------------------------------------------
// offline 导入夹具：自带一对 ed25519 测试密钥，通过 COLANAS_UPDATE_PUBKEY 同时覆盖 TS 与 Rust 的公钥来源
// ---------------------------------------------------------------------------
const UPDATE_TEST_PUB_PEM = '-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA2ALBTNv8HGNnCh5J3ZN4ZIdkbtKzBqOd6AbtJLuWHBs=\n-----END PUBLIC KEY-----\n';
const UPDATE_TEST_PRIV_PEM = '-----BEGIN PRIVATE KEY-----\nMC4CAQAwBQYDK2VwBCIEIHfnSQ7HgLLMZ0/i0NWpPvdlIrbRmD+1FQlPfQPRYB1+\n-----END PRIVATE KEY-----\n';
process.env.COLANAS_UPDATE_PUBKEY = UPDATE_TEST_PUB_PEM;
process.env.COLANAS_UPDATE_NO_AUTORUN = '1';

function offlineSignB64(buf) {
  return require('crypto').sign(null, buf, UPDATE_TEST_PRIV_PEM).toString('base64');
}
function offlineManifestText(version, files) {
  const sorted = {};
  for (const k of Object.keys(files).sort()) sorted[k] = files[k];
  return JSON.stringify({ version, files: sorted });
}
function writeOfflinePkg(root, name, spec) {
  const dir = path.join(root, 'update', 'inbox', name);
  fs.mkdirSync(dir, { recursive: true });
  const w = (rel, content) => {
    const abs = path.join(dir, rel);
    fs.mkdirSync(path.dirname(abs), { recursive: true });
    fs.writeFileSync(abs, content);
  };
  if (spec.updateText !== undefined) {
    w('update.json', spec.updateText);
    if (!spec.skipSig) w('update.json.sig', spec.updateSig !== undefined ? spec.updateSig : offlineSignB64(Buffer.from(spec.updateText, 'utf8')));
  }
  if (spec.files) {
    for (const [rel, content] of Object.entries(spec.files)) w(path.join('files', rel), content);
  }
  if (spec.manifestVersion !== undefined) {
    const mfText = offlineManifestText(spec.manifestVersion, spec.manifestFiles || {});
    w('files/manifest.json', mfText);
    if (!spec.skipManifestSig) w('files/manifest.json.sig', spec.manifestSig !== undefined ? spec.manifestSig : offlineSignB64(Buffer.from(mfText, 'utf8')));
  }
}
const sha256Hex = (buf) => require('crypto').createHash('sha256').update(buf).digest('hex');
function writeOfflineFixtures() {
  const goodFiles = { 'web/app.js': 'console.log(9);', 'kernel/main.js': 'kernel9', 'electron/kernel-host.js': '//host' };
  const goodHashes = {};
  for (const [rel, content] of Object.entries(goodFiles)) goodHashes[rel] = sha256Hex(Buffer.from(content));
  const goodUpdate = JSON.stringify({ schema: 1, channel: 'stable', releasedAt: '2026-01-02T03:04:05.000Z', keyId: 'k2026a', notes: { zh: 'fixture' }, components: { server: { semver: '0.0.9', version: 9 } } });
  const zeroSig = Buffer.alloc(64).toString('base64');
  for (const dir of [tsDataDir, rsDataDir]) {
    // 正常包
    writeOfflinePkg(dir, 'pkg-good', { updateText: goodUpdate, files: goodFiles, manifestVersion: 9, manifestFiles: goodHashes });
    // 缺 .sig
    writeOfflinePkg(dir, 'pkg-nosig', { updateText: goodUpdate, skipSig: true });
    // 非 JSON
    writeOfflinePkg(dir, 'pkg-badjson', { updateText: 'not json', updateSig: 'x' });
    // 缺 keyId
    writeOfflinePkg(dir, 'pkg-nokey', { updateText: '{"schema":1}', updateSig: 'x' });
    // 签名错误
    writeOfflinePkg(dir, 'pkg-badsig', { updateText: goodUpdate, updateSig: zeroSig });
    // 结构不合法（schema=2 且缺 releasedAt），签名合法
    writeOfflinePkg(dir, 'pkg-badstruct', { updateText: JSON.stringify({ schema: 2, keyId: 'k2026a', components: { server: { semver: '0.0.9', version: 9 } } }) });
    // 没有 server 组件
    writeOfflinePkg(dir, 'pkg-noserver', { updateText: JSON.stringify({ schema: 1, channel: 'stable', releasedAt: '2026-01-02T03:04:05.000Z', keyId: 'k2026a', components: { client_pc: { semver: '1.0.0', version: 10000 } } }) });
    // 缺 files/manifest.json
    writeOfflinePkg(dir, 'pkg-nofiles', { updateText: goodUpdate });
    // 版本清单签名错误
    writeOfflinePkg(dir, 'pkg-badversionsig', { updateText: goodUpdate, files: goodFiles, manifestVersion: 9, manifestFiles: goodHashes, manifestSig: zeroSig });
    // 版本不一致（manifest 8 vs server 9）
    writeOfflinePkg(dir, 'pkg-mismatch', { updateText: goodUpdate, files: goodFiles, manifestVersion: 8, manifestFiles: goodHashes });
    // 缺文件
    writeOfflinePkg(dir, 'pkg-missingfile', { updateText: goodUpdate, files: { 'web/app.js': goodFiles['web/app.js'] }, manifestVersion: 9, manifestFiles: { 'web/app.js': goodHashes['web/app.js'], 'kernel/missing.js': sha256Hex(Buffer.from('x')) } });
    // 摘要不符
    writeOfflinePkg(dir, 'pkg-badhash', { updateText: goodUpdate, files: { 'web/app.js': goodFiles['web/app.js'] }, manifestVersion: 9, manifestFiles: { 'web/app.js': '0'.repeat(64) } });
    // 非法路径段
    writeOfflinePkg(dir, 'pkg-evilpath', { updateText: goodUpdate, manifestVersion: 9, manifestFiles: { '../evil.js': sha256Hex(Buffer.from('x')) } });
    // Windows 保留名
    writeOfflinePkg(dir, 'pkg-reserved', { updateText: goodUpdate, manifestVersion: 9, manifestFiles: { 'con.txt': sha256Hex(Buffer.from('x')) } });
  }
}
// ---------------------------------------------------------------------------
// /update/check 用的本地 HTTP mock（固定端口 45917）：提供 update.json 及其签名/contents API/badsig/legacy/404
// ---------------------------------------------------------------------------
const MOCK_PORT = 45917;
const mockFiles = new Map();
function mockFile(pathname, body, ct) {
  mockFiles.set(pathname, { body, ct: ct || 'application/octet-stream' });
}
const MOCK_ORIGIN = 'http://127.0.0.1:' + MOCK_PORT;
let mockManifestText = '';
let mockServerStarted = null;
function mockSignature() {
  return offlineSignB64(Buffer.from(mockManifestText, 'utf8'));
}
function mockManifest1() {
  mockManifestText = JSON.stringify({
    schema: 1,
    channel: 'stable',
    releasedAt: '2026-01-03T00:00:00.000Z',
    keyId: 'k2026a',
    notes: { zh: '新版本', en: 'new' },
    components: {
      server: {
        semver: '0.0.10',
        version: 10,
        critical: true,
        full: { size: 12345, sha256: 'aa', urls: [MOCK_ORIGIN + '/full.bin'] },
        delta: {
          from: ['0.0.9'],
          files: [
            { path: 'a.js', size: 100, sha256: 'bb' },
            { path: 'b.js', size: 50, sha256: 'cc', br: { size: 20 } },
          ],
          bundles: [{ name: 'small.tar', size: 30, sha256: 'dd', members: [] }],
          urlBase: [],
          manifest: { size: 1, sha256: 'ee', urls: [] },
        },
      },
      client_pc: {
        semver: '2.0.0',
        version: 20000,
        assets: {
          setup: {
            size: 1000,
            sha256: '0123456789abcdef1234567890abcdef1234567890abcdef1234567890abcdef',
            urls: [MOCK_ORIGIN + '/asset-404'],
          },
        },
      },
      client_android: {
        semver: '1.5.0',
        version: 10500,
        versionCode: 1500,
        assets: { apk: { size: 500, sha256: 'aaaaaaaaaaaaaaaa1111', urls: [MOCK_ORIGIN + '/asset-404'] } },
      },
    },
  });
}
function mockManifest2() {
  mockManifestText = JSON.stringify({
    schema: 1,
    channel: 'stable',
    releasedAt: '2026-01-04T00:00:00.000Z',
    keyId: 'k2026a',
    minShell: '1.0.0',
    notes: { zh: '第二版' },
    components: {
      server: { semver: '0.0.11', version: 11, full: { size: 222, sha256: 'ab', urls: [MOCK_ORIGIN + '/full.bin'] } },
      client_pc: {
        semver: '2.0.0',
        version: 20000,
        assets: {
          setup: {
            size: 1000,
            sha256: '0123456789abcdef1234567890abcdef1234567890abcdef1234567890abcdef',
            urls: [MOCK_ORIGIN + '/asset-404'],
          },
        },
      },
      client_android: {
        semver: '1.6.0',
        version: 10600,
        versionCode: 1600,
        assets: {
          apk_tv: { size: 600, sha256: 'bbbb', urls: [MOCK_ORIGIN + '/asset-404'] },
          apk_photo: { size: 700, sha256: 'cccc', urls: [MOCK_ORIGIN + '/asset-404'] },
        },
      },
    },
  });
}
let installManifestText = '';
function installHash(buf) {
  return require('crypto').createHash('sha256').update(buf).digest('hex');
}
function installUseManifest(obj) {
  installManifestText = JSON.stringify(obj);
}
function installPhaseSame() {
  installUseManifest({
    schema: 1, channel: 'stable', releasedAt: '2026-01-05T00:00:00.000Z', keyId: 'k2026a',
    components: { server: { semver: '0.0.9', version: 9 } },
  });
}
function installPhaseFull() {
  const exe = Buffer.from([0x4d, 0x5a, 0x00, 0x00]);
  mockFile('/install/ColaNasOs-Setup.exe', exe);
  installUseManifest({
    schema: 1, channel: 'stable', releasedAt: '2026-01-06T00:00:00.000Z', keyId: 'k2026a',
    components: { server: { semver: '0.0.12', version: 12, full: { size: exe.length, sha256: installHash(exe), urls: [MOCK_ORIGIN + '/install/ColaNasOs-Setup.exe'] } } },
  });
}
function installPhaseDelta() {
  const newApp = Buffer.from('console.log("new app v13");\n');
  const brPlain = Buffer.from('export const brValue = 42;\n');
  const brBuf = require('zlib').brotliCompressSync(brPlain);
  const bundleData = Buffer.from('module.exports = "bundle-file";\n');
  const header = Buffer.from(JSON.stringify({ version: 1, entries: [{ path: 'lib/bundle.js', offset: 0, size: bundleData.length, sha256: installHash(bundleData) }] }));
  const len = Buffer.alloc(4); len.writeUInt32LE(header.length, 0);
  const brb = require('zlib').brotliCompressSync(Buffer.concat([Buffer.from('CNB1'), len, header, bundleData]));
  const baseContent = Buffer.from('BASE-OLD');
  const filesObj = {};
  const entries = { 'app.js': installHash(newApp), 'web/br.js': installHash(brPlain), 'lib/bundle.js': installHash(bundleData), 'base.js': installHash(baseContent) };
  for (const k of Object.keys(entries).sort()) filesObj[k] = entries[k];
  const vmText = JSON.stringify({ version: 13, files: filesObj });
  mockFile('/install/vm/manifest.json', vmText, 'text/plain; charset=utf-8');
  mockFile('/install/vm/manifest.json.sig.json', JSON.stringify({ keyId: 'k2026a', sig: offlineSignB64(Buffer.from(vmText, 'utf8')) }), 'application/json');
  mockFile('/install/dl/app.js', newApp);
  mockFile('/install/dl/br.js.br', brBuf);
  mockFile('/install/dl/small.brb', brb);
  installUseManifest({
    schema: 1, channel: 'stable', releasedAt: '2026-01-07T00:00:00.000Z', keyId: 'k2026a',
    components: {
      server: {
        semver: '0.0.13', version: 13,
        delta: {
          from: ['0.0.9'],
          files: [
            { path: 'app.js', size: newApp.length, sha256: installHash(newApp), urls: [MOCK_ORIGIN + '/install/dl/app.js'] },
            { path: 'web/br.js', size: brPlain.length, sha256: installHash(brPlain), br: { size: brBuf.length, sha256: installHash(brBuf) }, urls: [MOCK_ORIGIN + '/install/dl/br.js.br'] },
          ],
          bundles: [{ name: 'small.brb', size: brb.length, sha256: installHash(brb), urls: [MOCK_ORIGIN + '/install/dl/small.brb'] }],
          urlBase: [],
          manifest: { size: vmText.length, sha256: installHash(Buffer.from(vmText, 'utf8')), urls: [MOCK_ORIGIN + '/install/vm/manifest.json'] },
        },
      },
    },
  });
}
function installFixtures() {
  for (const dir of [tsDataDir, rsDataDir]) {
    const v = path.join(dir, 'versions');
    fs.rmSync(v, { recursive: true, force: true });
    fs.mkdirSync(path.join(v, 'D007'), { recursive: true });
    fs.mkdirSync(path.join(v, 'D009'), { recursive: true });
    fs.writeFileSync(path.join(v, 'D007', 'version.json'), JSON.stringify({ semver: '0.0.7', version: 7 }));
    fs.writeFileSync(path.join(v, 'D009', 'version.json'), JSON.stringify({ semver: '0.0.9', version: 9 }));
    fs.writeFileSync(path.join(v, 'D009', 'base.js'), 'BASE-OLD');
    fs.writeFileSync(path.join(v, 'current.json'), JSON.stringify({ id: 'D009', at: 1700000000000 }));
    const cache = path.join(dir, 'update', 'cache');
    fs.rmSync(cache, { recursive: true, force: true });
  }
  installPhaseSame();
}
function mockPhase1Init() {
  mockManifest1();
}
function mockPhase2() {
  mockManifest2();
}
function ensureMockServer() {
  if (mockServerStarted) return mockServerStarted;
  mockServerStarted = new Promise((resolve, reject) => {
    const srv = require('http').createServer((req, res) => {
      try {
        const p = new URL(req.url, 'http://x').pathname;
        const send = (code, body, ct) => {
          res.writeHead(code, { 'content-type': ct || 'text/plain; charset=utf-8' });
          res.end(body);
        };
        if (req.method === 'POST' && p === '/hook/ok') return send(200, 'ok', 'text/plain');
        if (req.method === 'POST' && p === '/hook/fail') return send(500, 'err', 'text/plain');
        if (p.startsWith('/bad404/')) return send(404, 'nope');
        if (p.startsWith('/contents/')) {
          const sigObj = JSON.stringify({ keyId: 'k2026a', sig: mockSignature() });
          if (p.endsWith('.sig.json')) return send(200, JSON.stringify({ encoding: 'base64', content: Buffer.from(sigObj, 'utf8').toString('base64') }), 'application/json');
          if (p.endsWith('update.json')) return send(200, JSON.stringify({ encoding: 'base64', content: Buffer.from(mockManifestText, 'utf8').toString('base64') }), 'application/json');
          return send(404, 'nope');
        }
        if (p.startsWith('/badsig/')) {
          if (p.endsWith('.sig.json')) return send(200, JSON.stringify({ keyId: 'k2026a', sig: Buffer.alloc(64).toString('base64') }), 'application/json');
          if (p.endsWith('update.json')) return send(200, mockManifestText, 'text/plain');
          return send(404, 'nope');
        }
        if (p.startsWith('/legacy/')) {
          if (p.endsWith('.sig.json')) return send(404, 'nope');
          if (p.endsWith('update.json.sig')) return send(200, mockSignature(), 'text/plain');
          if (p.endsWith('update.json')) return send(200, mockManifestText, 'text/plain');
          return send(404, 'nope');
        }
        if (p === '/install/update.json') return send(200, installManifestText, 'text/plain; charset=utf-8');
        if (p === '/install/update.json.sig.json') return send(200, JSON.stringify({ keyId: 'k2026a', sig: offlineSignB64(Buffer.from(installManifestText, 'utf8')) }), 'application/json');
        if (p.startsWith('/tmdb/')) {
          const sendJson = (code, obj) => send(code, JSON.stringify(obj), 'application/json');
          const sub = p.slice('/tmdb'.length);
          const sp = new URL(req.url, 'http://x').searchParams;
          const movieCards = [
            { id: 101, title: '电影 一号', original_title: 'Movie One', overview: '简介一', poster_path: '/p1.jpg', backdrop_path: '/b1.jpg', release_date: '2024-05-01', vote_average: 8.2, popularity: 50 },
            { id: 102, name: '剧集二', original_name: 'TV Two', overview: '', poster_path: null, backdrop_path: '', first_air_date: '2023-01-02', vote_average: 7.5, popularity: 80 },
            { id: 103, title: 'Plain', original_title: 'Plain O', overview: null, poster_path: null, backdrop_path: null, release_date: 'bad', vote_average: null, popularity: 5 },
          ];
          const tvCards = [
            { id: 201, name: '剧集甲', original_name: 'TV Alpha', overview: '剧简介', poster_path: '/tv1.jpg', first_air_date: '2021-03-04', vote_average: 8.8, popularity: 20 },
          ];
          if (sub === '/configuration') return sendJson(200, { images: { secure_base_url: MOCK_ORIGIN + '/tmdbimg' } });
          if (sub === '/discover/movie') {
            const lang = sp.get('with_original_language');
            const ja1 = { id: 201, title: 'JA1', original_title: 'JA1o', overview: 'j1', poster_path: '/j1.jpg', release_date: '2021-01-01', vote_average: 7.1, popularity: 10 };
            const ja2 = { id: 202, title: 'JA2', original_title: 'JA2o', overview: 'j2', poster_path: null, release_date: '2022-02-02', vote_average: 7.2, popularity: 30 };
            const ja2en = { id: 202, title: 'JA2-en', original_title: 'JA2en', overview: 'dup', poster_path: '/dup.jpg', release_date: '2022-02-02', vote_average: 1, popularity: 30 };
            const en3 = { id: 203, title: 'EN3', original_title: 'EN3o', overview: 'e3', poster_path: '/e3.jpg', release_date: '2023-03-03', vote_average: 7.3, popularity: 40 };
            if (lang === 'ja') return sendJson(200, { page: 1, total_pages: 1, results: [ja1, ja2] });
            if (lang === 'en') return sendJson(200, { page: 1, total_pages: 1, results: [ja2en, en3] });
            return sendJson(200, { page: Number(sp.get('page')) || 1, total_pages: 3, results: movieCards });
          }
          if (sub === '/search/movie') {
            const c104 = { id: 104, title: '搜索片', original_title: 'Search One', overview: '搜', poster_path: '/s1.jpg', release_date: '2022-12-31', vote_average: 6.4, popularity: 1 };
            return sendJson(200, { page: Number(sp.get('page')) || 1, total_pages: 2, results: [movieCards[0], c104] });
          }
          if (sub === '/search/tv') return sendJson(200, { page: 1, total_pages: 1, results: tvCards });
          if (sub === '/movie/550') return sendJson(200, {
            id: 550, title: '搏击俱乐部', original_title: 'Fight Club', overview: '双重人格',
            poster_path: '/fc.jpg', backdrop_path: '/fcb.jpg', release_date: '1999-10-15',
            runtime: 139, vote_average: 8.4, vote_count: 25000,
            genres: [{ name: '剧情' }, { name: '' }, { name: '惊悚' }],
            credits: { cast: [
              { name: '演员A', character: '角色A', profile_path: '/a.jpg' },
              { name: '', character: '无名', profile_path: '/x.jpg' },
              { name: '演员B', character: '', profile_path: null },
            ] },
            external_ids: { imdb_id: 'tt0137523' },
            seasons: [{ season_number: 0, name: '特别篇', episode_count: 1 }, { season_number: 1, name: '第一季', episode_count: 10 }],
            status: 'Released', tagline: '规则一', original_language: 'en',
            number_of_seasons: 1, number_of_episodes: 10,
            production_countries: [{ name: '美国' }, { name: '' }], origin_country: ['US', '美国'],
            networks: [{ name: 'Fox' }], production_companies: [{ name: 'Regency' }], created_by: [{ name: 'David' }],
          });
          if (sub === '/tv/1396') return sendJson(200, {
            id: 1396, name: '绝命毒师', original_name: 'Breaking Bad', overview: '剧集简介',
            poster_path: '/bb.jpg', backdrop_path: null, first_air_date: '2008-01-20',
            vote_average: 9.1, vote_count: 14000, status: 'Ended', tagline: '', original_language: 'en',
            number_of_seasons: 5, number_of_episodes: 62,
            genres: [{ name: '剧情' }, { name: '犯罪' }],
            credits: { cast: [{ name: '老白', character: 'Walter', profile_path: '/w.jpg' }] },
            external_ids: { imdb_id: 'tt0903747' },
            seasons: [{ season_number: 0, name: '特别篇', episode_count: 2 }, { season_number: 1, name: '第 1 季', episode_count: 7 }],
            production_countries: [], origin_country: ['US'],
            networks: [{ name: 'AMC' }], production_companies: [{ name: 'Sony' }], created_by: [{ name: 'Vince' }],
          });
          if (/^\/movie\/\d+$/.test(sub) || /^\/tv\/\d+$/.test(sub)) return send(404, JSON.stringify({ status_message: 'not found' }), 'application/json');
          const isTv = sub.includes('/tv/');
          return sendJson(200, { page: Number(sp.get('page')) || 1, total_pages: isTv ? 2 : 3, results: isTv ? tvCards : movieCards });
        }
        if (p.startsWith('/tmdb500/')) return send(500, JSON.stringify({ status_message: 'boom' }), 'application/json');
        if (p.startsWith('/tmdbimg/')) {
          if (p.includes('missing')) return send(404, 'nope', 'text/plain');
          return send(200, 'IMG_FAKE_123', 'image/png');
        }
        if (mockFiles.has(p)) { const f = mockFiles.get(p); return send(200, f.body, f.ct); }
        if (p === '/update.json') return send(200, mockManifestText, 'text/plain; charset=utf-8');
        if (p === '/update.json.sig.json') return send(200, JSON.stringify({ keyId: 'k2026a', sig: mockSignature() }), 'application/json');
        return send(404, 'nope');
      } catch {
        res.writeHead(500);
        res.end('err');
      }
    });
    srv.on('error', reject);
    srv.listen(MOCK_PORT, '127.0.0.1', () => resolve(srv));
  });
  return mockServerStarted;
}
function harmonizeTrash() {
  for (const dir of [tsFilesDir, rsFilesDir]) {
    const base = path.join(dir, '.colanas-trash');
    if (!fs.existsSync(base)) continue;
    const entries = fs
      .readdirSync(base, { withFileTypes: true })
      .filter((e) => e.isDirectory())
      .map((e) => e.name);
    const fixed = entries.filter((n) => /^B\d+$/.test(n));
    let next = fixed.length ? Math.max(...fixed.map((n) => Number(n.slice(1)))) + 1 : 1;
    for (const name of entries.filter((n) => !/^B\d+$/.test(n)).sort()) {
      fs.renameSync(path.join(base, name), path.join(base, 'B' + next));
      next++;
    }
  }
}

const requests = [
  { name: '401 no token', method: 'GET', url: '/api/v1/files/list' },
  { name: '401 unknown api no token', method: 'GET', url: '/api/v1/nope' },
  { name: '401 tasks no token', method: 'GET', url: '/api/v1/tasks' },
  { name: 'GET /nope → static index.html', method: 'GET', url: '/nope', rawText: true },
  { name: 'POST /nope → 404 json', method: 'POST', url: '/nope' },
  { name: 'dev-token bad json', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': JSON_CT }, body: '{bad' },
  { name: 'dev-token empty json', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': JSON_CT }, body: '' },
  { name: 'dev-token no ctype with body', method: 'POST', url: '/api/v1/auth/dev-token', body: 'x' },
  { name: 'dev-token form ctype', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'application/x-www-form-urlencoded' }, body: 'a=1' },
  { name: 'dev-token proto poison', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': JSON_CT }, body: '{"__proto__":{"a":1}}' },
  { name: 'dev-token ok', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ sub: 'u1', scopes: ['tasks:read'] }) },
  { name: 'dev-token defaults', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': JSON_CT }, body: '{}' },
  { name: 'dev-token text/plain body', method: 'POST', url: '/api/v1/auth/dev-token', headers: { 'content-type': 'text/plain' }, body: 'hello' },
  { name: 'events recent wrong scope', method: 'GET', url: '/api/v1/events/recent', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list limit=2', method: 'GET', url: '/api/v1/tasks?limit=2', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list limit=abc', method: 'GET', url: '/api/v1/tasks?limit=abc', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list state=pending', method: 'GET', url: '/api/v1/tasks?state=pending', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks list bad token', method: 'GET', url: '/api/v1/tasks', headers: { authorization: 'Bearer abc.def.ghi' } },
  { name: 'task get missing', method: 'GET', url: '/api/v1/tasks/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'unknown api authed', method: 'GET', url: '/api/v1/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'unknown api authed POST', method: 'POST', url: '/api/v1/nope', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'tasks cancel no id', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': JSON_CT }, body: '{}' },
  { name: 'tasks cancel unknown id', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'tasks cancel wrong scope', method: 'POST', url: '/api/v1/tasks/cancel', headers: { authorization: 'Bearer ' + tokTasksRead, 'content-type': JSON_CT }, body: '{}' },
  { name: 'tasks pause empty', method: 'POST', url: '/api/v1/tasks/pause', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': JSON_CT }, body: '{}' },
  { name: 'tasks resume empty', method: 'POST', url: '/api/v1/tasks/resume', headers: { authorization: 'Bearer ' + tokTasksWrite, 'content-type': JSON_CT }, body: '{}' },
  { name: 'events recent ok', method: 'GET', url: '/api/v1/events/recent', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent since=-1', method: 'GET', url: '/api/v1/events/recent?since=-1', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent limit=abc', method: 'GET', url: '/api/v1/events/recent?limit=abc', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'events recent limit=101', method: 'GET', url: '/api/v1/events/recent?limit=101', headers: { authorization: 'Bearer ' + tokEventsRead } },
  { name: 'ready', method: 'GET', url: '/ready' },
  { name: 'health', method: 'GET', url: '/health' },
  { name: 'HEAD health', method: 'HEAD', url: '/health' },
  { name: 'HEAD openapi', method: 'HEAD', url: '/openapi.json' },
  { name: 'openapi.json', method: 'GET', url: '/openapi.json', deepJson: true },
  { name: 'admin tasks list', method: 'GET', url: '/api/v1/tasks?limit=5', headers: { authorization: A } },
  { name: 'dev CORS preflight', method: 'OPTIONS', url: '/api/v1/tasks', headers: { origin: 'http://localhost:5173' }, headersOnly: true },
  { name: 'dev CORS simple', method: 'GET', url: '/health', headers: { origin: 'http://localhost:5173' }, corsCheck: true },

  // ------------------------------------------------------------------ files 域（P2a-T1）
  { name: 'files list wrong scope', method: 'GET', url: '/api/v1/files/list', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'files list root admin', method: 'GET', url: '/api/v1/files/list', headers: { authorization: A } },
  { name: 'files list root files:read', method: 'GET', url: '/api/v1/files/list', headers: { authorization: FR } },
  { name: 'files list sub', method: 'GET', url: '/api/v1/files/list?path=sub', headers: { authorization: A } },
  { name: 'files list nested', method: 'GET', url: '/api/v1/files/list?path=sub/nested', headers: { authorization: A } },
  { name: 'files list missing', method: 'GET', url: '/api/v1/files/list?path=nope', headers: { authorization: A } },
  { name: 'files list file-as-dir', method: 'GET', url: '/api/v1/files/list?path=a.txt', headers: { authorization: A } },
  { name: 'files list escape', method: 'GET', url: '/api/v1/files/list?path=..%2F..%2Fetc', headers: { authorization: A } },
  { name: 'files list limit=0', method: 'GET', url: '/api/v1/files/list?limit=0', headers: { authorization: A } },
  { name: 'files list limit=abc', method: 'GET', url: '/api/v1/files/list?limit=abc', headers: { authorization: A } },
  { name: 'files roots', method: 'GET', url: '/api/v1/files/roots', headers: { authorization: A } },
  { name: 'files thumb txt rejected', method: 'GET', url: '/api/v1/files/thumb?path=a.txt', headers: { authorization: A } },
  { name: 'files thumb no path', method: 'GET', url: '/api/v1/files/thumb', headers: { authorization: A } },
  { name: 'files thumb png', method: 'GET', url: '/api/v1/files/thumb?path=pic.png&size=64', headers: { authorization: A } },
  { name: 'files check exists', method: 'POST', url: '/api/v1/files/check', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'a.txt', size: 11 }) },
  { name: 'files check new', method: 'POST', url: '/api/v1/files/check', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', size: 10 }) },
  { name: 'files check no path', method: 'POST', url: '/api/v1/files/check', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'files check size neg', method: 'POST', url: '/api/v1/files/check', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'a.txt', size: -1 }) },
  { name: 'files check path num coerced', method: 'POST', url: '/api/v1/files/check', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 123 }) },
  { name: 'files chunk bad index', method: 'POST', url: '/api/v1/files/chunk?path=new.bin&index=-1&total=2', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.from('he') },
  { name: 'files chunk out of range', method: 'POST', url: '/api/v1/files/chunk?path=new.bin&index=2&total=2', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.from('he') },
  { name: 'files chunk empty', method: 'POST', url: '/api/v1/files/chunk?path=new.bin&index=0&total=2', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.alloc(0) },
  { name: 'files chunk 0', method: 'POST', url: '/api/v1/files/chunk?path=new.bin&index=0&total=2', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.from('hello') },
  { name: 'files merge missing chunks', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', total: 2, size: 10, hash: SHA_HELLOWORLD }) },
  { name: 'files chunk 1', method: 'POST', url: '/api/v1/files/chunk?path=new.bin&index=1&total=2', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.from('world') },
  { name: 'files merge bad size', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', total: 2, size: 9 }) },
  { name: 'files merge bad hash', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', total: 2, size: 10, hash: '0'.repeat(64) }) },
  { name: 'files merge ok', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', total: 2, size: 10, hash: SHA_HELLOWORLD }) },
  { name: 'files merge idempotent', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'new.bin', total: 2, size: 10, hash: SHA_HELLOWORLD }) },
  { name: 'files merge zero byte', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'zero.txt', total: 0 }) },
  { name: 'files merge missing total', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'x' }) },
  { name: 'files list after uploads', method: 'GET', url: '/api/v1/files/list?path=', headers: { authorization: A } },
  { name: 'files download full', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A }, checkHeaders: ['etag', 'last-modified', 'accept-ranges', 'cache-control', 'content-disposition', 'content-length', 'content-range'] },
  { name: 'files download range 0-4', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=0-4' }, checkHeaders: ['etag', 'content-range', 'content-length', 'content-disposition'] },
  { name: 'files download range 6-', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=6-' } },
  { name: 'files download suffix', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=-3' } },
  { name: 'files download bad range', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=50-60' }, checkHeaders: ['etag', 'content-range', 'content-length'] },
  { name: 'files download inline', method: 'GET', url: '/api/v1/files/download?path=a.txt&inline=1', headers: { authorization: A }, checkHeaders: ['content-disposition'] },
  { name: 'files download unicode name', method: 'GET', url: '/api/v1/files/download?path=' + encodeURIComponent('中文 名.md'), headers: { authorization: A }, checkHeaders: ['etag', 'content-disposition', 'content-length'] },
  { name: 'files download missing', method: 'GET', url: '/api/v1/files/download?path=nope', headers: { authorization: A } },
  { name: 'files download dir', method: 'GET', url: '/api/v1/files/download?path=sub', headers: { authorization: A } },
  { name: 'files download 304', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, 'if-none-match': ETAG_A_TXT }, checkHeaders: ['etag', 'last-modified', 'accept-ranges', 'cache-control'] },
  { name: 'files download 304 star', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, 'if-none-match': '*' } },
  { name: 'files download if-range mismatch', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=0-3', 'if-range': '"nope"' } },
  { name: 'files download multi-range ignored', method: 'GET', url: '/api/v1/files/download?path=a.txt', headers: { authorization: A, range: 'bytes=0-1,4-5' } },
  { name: 'files mkdir no body', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A } },
  { name: 'files mkdir empty obj', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'files mkdir empty path', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '' }) },
  { name: 'files mkdir exists', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'sub' }) },
  { name: 'files mkdir nested', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'newdir/x' }) },
  { name: 'files mkdir path num coerced', method: 'POST', url: '/api/v1/files/mkdir', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 123 }) },
  { name: 'files rename bad name', method: 'POST', url: '/api/v1/files/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'sub/b.txt', name: 'x/y' }) },
  { name: 'files rename missing name', method: 'POST', url: '/api/v1/files/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'a.txt' }) },
  { name: 'files rename ok', method: 'POST', url: '/api/v1/files/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'sub/b.txt', name: 'c.txt' }) },
  { name: 'files list sub after rename', method: 'GET', url: '/api/v1/files/list?path=sub', headers: { authorization: A } },
  { name: 'files move empty paths', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: [], to: 'sub' }) },
  { name: 'files move into trash', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub/c.txt'], to: '.colanas-trash' }) },
  { name: 'files move to missing dir', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub/c.txt'], to: 'nodir' }) },
  { name: 'files move into itself', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub'], to: 'sub' }) },
  { name: 'files move ok', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub/c.txt'], to: 'newdir/x' }) },
  { name: 'files copy ok', method: 'POST', url: '/api/v1/files/move', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['newdir/x/c.txt'], to: 'sub', copy: true }) },
  { name: 'files list sub after copy', method: 'GET', url: '/api/v1/files/list?path=sub', headers: { authorization: A } },
  { name: 'files delete empty paths', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: [] }) },
  { name: 'files delete root refused', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['.'] }) },
  { name: 'files delete escape refused', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['../x'] }) },
  { name: 'files delete to trash', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub/c.txt'] }) },
  { name: 'files trash list', method: 'GET', url: '/api/v1/files/trash', headers: { authorization: A }, before: harmonizeTrash },
  { name: 'files trash restore missing', method: 'POST', url: '/api/v1/files/trash/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batch: 'B1', paths: ['nope.txt'] }) },
  { name: 'files trash restore ok', method: 'POST', url: '/api/v1/files/trash/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batch: 'B1', paths: ['sub/c.txt'] }) },
  { name: 'files list sub after restore', method: 'GET', url: '/api/v1/files/list?path=sub', headers: { authorization: A } },
  { name: 'files delete again to trash', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['sub/c.txt'] }) },
  { name: 'files trash list 2 batches', method: 'GET', url: '/api/v1/files/trash', headers: { authorization: A }, before: harmonizeTrash },
  { name: 'files trash empty batch', method: 'POST', url: '/api/v1/files/trash/empty', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batch: 'B2' }) },
  { name: 'files trash empty all', method: 'POST', url: '/api/v1/files/trash/empty', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'files trash list empty', method: 'GET', url: '/api/v1/files/trash', headers: { authorization: A } },
  { name: 'files trash empty bad batch', method: 'POST', url: '/api/v1/files/trash/empty', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batch: '../x' }) },
  { name: 'files restore bad batch', method: 'POST', url: '/api/v1/files/trash/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batch: '../x', paths: ['a'] }) },
  { name: 'files delete permanent', method: 'POST', url: '/api/v1/files/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['empty.txt'], permanent: true }) },
  { name: 'files op-logs bad status', method: 'GET', url: '/api/v1/files/op-logs?status=nope', headers: { authorization: A } },
  { name: 'files op-logs shape', method: 'GET', url: '/api/v1/files/op-logs?limit=3', headers: { authorization: A }, statusOnly: true },
  { name: 'files search no q', method: 'GET', url: '/api/v1/files/search', headers: { authorization: A } },
  { name: 'files search space q', method: 'GET', url: '/api/v1/files/search?q=%20', headers: { authorization: A } },
  { name: 'files search 1 char', method: 'GET', url: '/api/v1/files/search?q=a', headers: { authorization: A } },
  { name: 'files search fts phrase', method: 'GET', url: '/api/v1/files/search?q=abc', headers: { authorization: A } },
  { name: 'files index start', method: 'POST', url: '/api/v1/files/index', headers: { authorization: A } },
  { name: 'files index start reused', method: 'POST', url: '/api/v1/files/index', headers: { authorization: A } },
  { name: 'files index status', method: 'GET', url: '/api/v1/files/index/status', headers: { authorization: A }, statusOnly: true },
  // P3-T2：等两套内核都扫完（TS 需拉起 sidecar）再对账索引状态与 FTS 命中
  { name: 'files index completed status', method: 'GET', url: '/api/v1/files/index/status', headers: { authorization: A }, waitIndex: true, normKeys: ['updatedAt', 'maxTxMs'] },
  { name: 'files index search pic after scan', method: 'GET', url: '/api/v1/files/search?q=pic.png', headers: { authorization: A } },

  // ------------------------------------------------------------------ transfer 域（P2a-T2）
  { name: 'transfer prune clear', method: 'POST', url: '/api/v1/transfer/prune', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 0 }) },
  { name: 'transfer sessions no match', method: 'GET', url: '/api/v1/transfer/sessions?q=zzz-no-match', headers: { authorization: A } },
  { name: 'transfer begin id1', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-1', path: 'tf-test/one.bin', size: 100, totalChunks: 4 }), normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer get id1', method: 'GET', url: '/api/v1/transfer/sessions/tr-test-1', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer get missing', method: 'GET', url: '/api/v1/transfer/sessions/nope', headers: { authorization: A } },
  { name: 'transfer finish id1', method: 'POST', url: '/api/v1/transfer/finish', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-1' }) },
  { name: 'transfer get id1 done', method: 'GET', url: '/api/v1/transfer/sessions/tr-test-1', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer finish missing', method: 'POST', url: '/api/v1/transfer/finish', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'transfer finish empty body', method: 'POST', url: '/api/v1/transfer/finish', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'transfer finish empty id', method: 'POST', url: '/api/v1/transfer/finish', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'transfer begin id2 download', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-2', direction: 'download', path: 'tf-test/two.bin', size: 50 }), normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer pause id2', method: 'POST', url: '/api/v1/transfer/pause', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-2' }) },
  { name: 'transfer get id2 paused', method: 'GET', url: '/api/v1/transfer/sessions/tr-test-2', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer resume id2', method: 'POST', url: '/api/v1/transfer/resume', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-2' }) },
  { name: 'transfer cancel id2', method: 'POST', url: '/api/v1/transfer/cancel', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-2' }) },
  { name: 'transfer get id2 canceled', method: 'GET', url: '/api/v1/transfer/sessions/tr-test-2', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer begin id3', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-3', path: 'tf-test/three.bin', size: 10, totalChunks: 2, origin: 'desktop', device: 'PC' }), normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer begin reuse id3', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-4', path: 'tf-test/three.bin', size: 10 }), normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer begin invalid direction', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'tr-test-5', direction: 'sideways', path: 'tf-test/five.bin' }), normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer begin missing path', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'transfer begin empty path', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '' }) },
  { name: 'transfer begin no body', method: 'POST', url: '/api/v1/transfer/begin', headers: { authorization: A } },
  { name: 'transfer list one', method: 'GET', url: '/api/v1/transfer/sessions?q=tf-test/one.bin', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer list three', method: 'GET', url: '/api/v1/transfer/sessions?q=tf-test/three.bin', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer list canceled', method: 'GET', url: '/api/v1/transfer/sessions?state=canceled&q=tf-test/two.bin', headers: { authorization: A }, normKeys: ['createdAt', 'updatedAt', 'finishedAt'] },
  { name: 'transfer list limit=0', method: 'GET', url: '/api/v1/transfer/sessions?limit=0', headers: { authorization: A } },
  { name: 'transfer list wrong scope', method: 'GET', url: '/api/v1/transfer/sessions', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'transfer retention get default', method: 'GET', url: '/api/v1/transfer/retention', headers: { authorization: A } },
  { name: 'transfer retention set missing', method: 'POST', url: '/api/v1/transfer/retention', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'transfer retention set too big', method: 'POST', url: '/api/v1/transfer/retention', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 4000 }) },
  { name: 'transfer retention set 3', method: 'POST', url: '/api/v1/transfer/retention', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 3 }) },
  { name: 'transfer retention get 3', method: 'GET', url: '/api/v1/transfer/retention', headers: { authorization: A } },
  { name: 'transfer retention set 0', method: 'POST', url: '/api/v1/transfer/retention', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 0 }) },
  { name: 'transfer retention set 7', method: 'POST', url: '/api/v1/transfer/retention', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 7 }) },
  { name: 'transfer prune no body', method: 'POST', url: '/api/v1/transfer/prune', headers: { authorization: A } },
  { name: 'transfer prune bad days', method: 'POST', url: '/api/v1/transfer/prune', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: -1 }) },
  { name: 'transfer prune after', method: 'POST', url: '/api/v1/transfer/prune', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ days: 0 }) },
  { name: 'transfer list two after prune', method: 'GET', url: '/api/v1/transfer/sessions?q=tf-test/two.bin', headers: { authorization: A } },
  { name: 'transfer get pruned', method: 'GET', url: '/api/v1/transfer/sessions/tr-test-1', headers: { authorization: A } },

  // ------------------------------------------------------------------ system 域第一片（P2a-T3a）
  { name: 'system speed wrong scope', method: 'GET', url: '/api/v1/system/speed', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'system speed 256k', method: 'GET', url: '/api/v1/system/speed?bytes=262144', headers: { authorization: A }, checkHeaders: ['content-length', 'cache-control'] },
  { name: 'system speed small clamps', method: 'GET', url: '/api/v1/system/speed?bytes=1', headers: { authorization: A }, checkHeaders: ['content-length'] },
  { name: 'system speed big clamps', method: 'GET', url: '/api/v1/system/speed?bytes=999999999', headers: { authorization: A }, checkHeaders: ['content-length', 'cache-control'], statusOnly: true },
  { name: 'system speed non-numeric', method: 'GET', url: '/api/v1/system/speed?bytes=abc', headers: { authorization: A }, checkHeaders: ['content-length'], statusOnly: true },
  { name: 'system lan', method: 'GET', url: '/api/v1/system/lan', headers: { authorization: A }, statusOnly: true },
  { name: 'system lan wrong scope', method: 'GET', url: '/api/v1/system/lan', headers: { authorization: FR } },
  { name: 'system cache stats', method: 'GET', url: '/api/v1/system/cache/stats', headers: { authorization: A } },
  { name: 'system processes no match', method: 'GET', url: '/api/v1/system/processes?filter=zzzz-no-such-process', headers: { authorization: A } },
  { name: 'system processes limit=0', method: 'GET', url: '/api/v1/system/processes?limit=0', headers: { authorization: A } },
  { name: 'system processes filter too long', method: 'GET', url: '/api/v1/system/processes?filter=' + 'a'.repeat(65), headers: { authorization: A } },
  { name: 'system processes list', method: 'GET', url: '/api/v1/system/processes?limit=3', headers: { authorization: A }, statusOnly: true },
  { name: 'system exec not allowed', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'rm' }) },
  { name: 'system exec args dotdot', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami', args: ['..'] }) },
  { name: 'system exec missing command', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'system exec command too long', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'x'.repeat(65) }) },
  { name: 'system exec args too many', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami', args: Array.from({ length: 17 }, () => 'a') }) },
  { name: 'system exec cwd escape', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami', cwd: '../..' }) },
  { name: 'system exec whoami', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami' }), normKeys: ['ms'] },
  { name: 'system exec whoami cwd sub', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami', cwd: 'sub' }), normKeys: ['ms'] },
  { name: 'system exec wrong scope', method: 'POST', url: '/api/v1/system/exec', headers: { authorization: FR, 'content-type': JSON_CT }, body: JSON.stringify({ command: 'whoami' }) },
  { name: 'system kill pid 0', method: 'POST', url: '/api/v1/system/processes/kill', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ pid: 0 }) },
  { name: 'system kill pid 3', method: 'POST', url: '/api/v1/system/processes/kill', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ pid: 3 }) },
  { name: 'system kill missing', method: 'POST', url: '/api/v1/system/processes/kill', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ pid: 2147480000 }) },
  { name: 'system kill no body', method: 'POST', url: '/api/v1/system/processes/kill', headers: { authorization: A } },
  { name: 'system dev-log unauthorized', method: 'POST', url: '/api/v1/system/dev-log', headers: { 'content-type': JSON_CT }, body: '{}' },
  { name: 'system dev-log empty', method: 'POST', url: '/api/v1/system/dev-log', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'system dev-log entries', method: 'POST', url: '/api/v1/system/dev-log', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ entries: [{ level: 'warn', message: 'hello', app: 'smoke', platform: 'win', route: '/x', detail: 'd' }, { level: 'error', message: '  ' }, { message: 'second', ts: 1700000000 }] }) },
  { name: 'system perf-report post', method: 'POST', url: '/api/v1/system/perf-report', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ device: { app: 'colanas_os', platform: 'windows' }, window: { fps: 59.5, frames: 120, rasterP95: 3.2 } }) },
  { name: 'system perf-report get', method: 'GET', url: '/api/v1/system/perf-report', headers: { authorization: A } },
  { name: 'system perf-report post null window', method: 'POST', url: '/api/v1/system/perf-report', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ window: null }) },
  { name: 'system perf-report post no body', method: 'POST', url: '/api/v1/system/perf-report', headers: { authorization: A } },
  { name: 'system perf-report get 2', method: 'GET', url: '/api/v1/system/perf-report', headers: { authorization: A } },

  // ------------------------------------------------------------------ system 域第二片（settings.ts 第一片，P2a-T3b）
  { name: 'system logs default', method: 'GET', url: '/api/v1/system/logs', headers: { authorization: A }, before: writeLogFixtures },
  { name: 'system logs level=warn', method: 'GET', url: '/api/v1/system/logs?level=warn', headers: { authorization: A } },
  { name: 'system logs level=error limit=1', method: 'GET', url: '/api/v1/system/logs?level=error&limit=1', headers: { authorization: A } },
  { name: 'system logs page offset=1 limit=2', method: 'GET', url: '/api/v1/system/logs?offset=1&limit=2', headers: { authorization: A } },
  { name: 'system logs lines alias', method: 'GET', url: '/api/v1/system/logs?lines=3', headers: { authorization: A } },
  { name: 'system logs rotated', method: 'GET', url: '/api/v1/system/logs?file=kernel.log.1', headers: { authorization: A } },
  { name: 'system logs bad file name falls back', method: 'GET', url: '/api/v1/system/logs?file=other.log', headers: { authorization: A } },
  { name: 'system logs file too long', method: 'GET', url: '/api/v1/system/logs?file=' + 'a'.repeat(65), headers: { authorization: A } },
  { name: 'system logs bad level', method: 'GET', url: '/api/v1/system/logs?level=debug', headers: { authorization: A } },
  { name: 'system logs limit=0', method: 'GET', url: '/api/v1/system/logs?limit=0', headers: { authorization: A } },
  { name: 'system logs wrong scope', method: 'GET', url: '/api/v1/system/logs', headers: { authorization: FR } },
  { name: 'system settings get', method: 'GET', url: '/api/v1/system/settings', headers: { authorization: A }, normKeys: ['apiConcurrency'] },
  { name: 'system settings get wrong scope', method: 'GET', url: '/api/v1/system/settings', headers: { authorization: FR } },
  { name: 'system settings bad port', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ httpPort: 0 }) },
  { name: 'system settings hostname too long', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ hostname: '12345678901' }) },
  { name: 'system settings concurrency max', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiConcurrency: 9 }) },
  { name: 'system settings llm not object', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ llm: 'x' }) },
  { name: 'system settings llm provider too long', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ llm: { provider: 'p'.repeat(41) } }) },
  { name: 'system settings bad proxy', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ proxy: 'ftp://x' }) },
  { name: 'system settings save', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ hostname: '测试主机', welcome: 'hello', proxy: ' http://127.0.0.1:8888 ', apiConcurrency: 4, httpsEnabled: false, llm: { enabled: true, provider: 'deepseek', model: 'deepseek-chat', webSearch: true } }) },
  { name: 'system settings get after save', method: 'GET', url: '/api/v1/system/settings', headers: { authorization: A } },
  { name: 'system settings restore', method: 'POST', url: '/api/v1/system/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ hostname: 'ColaNas', welcome: '欢迎使用 ColaNasOs', proxy: '', apiConcurrency: 2, llm: { enabled: false, provider: 'deepseek', model: 'deepseek-chat', webSearch: false } }) },
  { name: 'system cache info', method: 'GET', url: '/api/v1/system/cache/info', headers: { authorization: A } },
  { name: 'system cache clear', method: 'POST', url: '/api/v1/system/cache/clear', headers: { authorization: A } },
  { name: 'system cache info cleared', method: 'GET', url: '/api/v1/system/cache/info', headers: { authorization: A } },
  { name: 'system cache stats after clear', method: 'GET', url: '/api/v1/system/cache/stats', headers: { authorization: A } },
  { name: 'system db compact', method: 'POST', url: '/api/v1/system/db/compact', headers: { authorization: A }, statusOnly: true },
  { name: 'system client-log missing message', method: 'POST', url: '/api/v1/system/client-log', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ level: 'info' }) },
  { name: 'system client-log bad level', method: 'POST', url: '/api/v1/system/client-log', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ level: 'debug', message: 'x' }) },
  { name: 'system client-log empty message', method: 'POST', url: '/api/v1/system/client-log', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ level: 'info', message: '  ' }) },
  { name: 'system client-log ok', method: 'POST', url: '/api/v1/system/client-log', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ level: 'warn', message: 'hello client', route: '/home', detail: 'stack' }) },
  { name: 'system client-log no scope token', method: 'POST', url: '/api/v1/system/client-log', headers: { authorization: FR, 'content-type': JSON_CT }, body: JSON.stringify({ level: 'error', message: 'boom' }) },
  { name: 'system client-log unauthorized', method: 'POST', url: '/api/v1/system/client-log', headers: { 'content-type': JSON_CT }, body: '{}' },

  // ------------------------------------------------------------------ system 域第三片（settings.ts TLS 三条，P2a-T3c）
  { name: 'system tls info empty', method: 'GET', url: '/api/v1/system/tls', headers: { authorization: A } },
  { name: 'system tls info wrong scope', method: 'GET', url: '/api/v1/system/tls', headers: { authorization: FR } },
  { name: 'system tls upload not pem', method: 'POST', url: '/api/v1/system/tls', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cert: 'not-a-cert', key: 'not-a-key' }) },
  { name: 'system tls upload missing key', method: 'POST', url: '/api/v1/system/tls', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cert: 'x' }) },
  { name: 'system tls upload empty cert', method: 'POST', url: '/api/v1/system/tls', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cert: '', key: 'x' }) },
  { name: 'system tls upload cert too long', method: 'POST', url: '/api/v1/system/tls', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cert: 'a'.repeat(200001), key: 'x' }) },
  { name: 'system tls upload garbage pem', method: 'POST', url: '/api/v1/system/tls', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cert: '-----BEGIN CERTIFICATE-----\nAAAA\n-----END CERTIFICATE-----', key: '-----BEGIN PRIVATE KEY-----\nAAAA\n-----END PRIVATE KEY-----' }), statusOnly: true },
  { name: 'system tls clear', method: 'POST', url: '/api/v1/system/tls/clear', headers: { authorization: A } },
  { name: 'system tls info after clear', method: 'GET', url: '/api/v1/system/tls', headers: { authorization: A } },
  { name: 'system monitor wrong scope', method: 'GET', url: '/api/v1/system/monitor', headers: { authorization: FR } },
  { name: 'system monitor ok (live metrics, status only)', method: 'GET', url: '/api/v1/system/monitor', headers: { authorization: A }, statusOnly: true },

  // ------------------------------------------------------------------ P2a-T4 update 域第一片（status/cancel/config/cache clear）
  { name: 'update status idle', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, before: writeUpdateFixtures },
  { name: 'update cancel idle', method: 'POST', url: '/api/v1/system/update/cancel', headers: { authorization: A } },
  { name: 'update status wrong scope', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: FR } },
  { name: 'update cancel wrong scope', method: 'POST', url: '/api/v1/system/update/cancel', headers: { authorization: FR } },
  { name: 'update config wrong scope', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: FR } },
  { name: 'update config get with fixtures', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A } },
  { name: 'update config channel too long', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ channel: 'c'.repeat(21) }) },
  { name: 'update config urls too many', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: Array.from({ length: 9 }, (_, i) => 'https://u' + i + '.example/update.json') }) },
  { name: 'update config url too long', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['x'.repeat(501)] }) },
  { name: 'update config autoCheck bad type', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ autoCheck: 'yes' }) },
  { name: 'update config save', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: [' https://a.example/u.json ', '', '   '], channel: 'pre', autoCheck: true }) },
  { name: 'update config get after save', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A } },
  { name: 'update config legacy url migrate', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['https://raw.gitcode.com/cocacola23/ColaNasOs/raw/main/release/update.json?inline=false', 'https://a.example/u.json'] }) },
  { name: 'update config empty urls save', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: [] }) },
  { name: 'update config get after empty', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A } },
  { name: 'update cache clear', method: 'POST', url: '/api/v1/system/update/cache/clear', headers: { authorization: A } },
  { name: 'update config after cache clear', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A } },

  // ------------------------------------------------------------------ P2a-T4 第二片（资产缓存 / 本地 APK / 本地更新源 三条隐藏分发路由）
  { name: 'update asset bad sha', method: 'GET', url: '/api/v1/system/update/asset/xyz/name.bin' },
  { name: 'update asset not cached', method: 'GET', url: '/api/v1/system/update/asset/ffffffffffffffff/none.bin', before: writeAssetFixtures },
  { name: 'update asset ok', method: 'GET', url: '/api/v1/system/update/asset/0123456789abcdef/app.bin' },
  { name: 'update asset ok 64sha', method: 'GET', url: '/api/v1/system/update/asset/0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef/app.bin' },
  { name: 'update asset range', method: 'GET', url: '/api/v1/system/update/asset/0123456789abcdef/app.bin', headers: { range: 'bytes=10-19' } },
  { name: 'update asset range open end', method: 'GET', url: '/api/v1/system/update/asset/0123456789abcdef/app.bin', headers: { range: 'bytes=190-' } },
  { name: 'update asset range beyond', method: 'GET', url: '/api/v1/system/update/asset/0123456789abcdef/app.bin', headers: { range: 'bytes=200-210' } },
  { name: 'update local-apk short sha', method: 'GET', url: '/api/v1/system/update/local-apk/0123456789abcdef/test.apk' },
  { name: 'update local-apk not found', method: 'GET', url: '/api/v1/system/update/local-apk/' + 'f'.repeat(64) + '/x.apk' },
  { name: 'update local-apk ok', method: 'GET', url: '/api/v1/system/update/local-apk/' + UPDATE_APK_SHA + '/test.apk' },
  { name: 'update local-apk range', method: 'GET', url: '/api/v1/system/update/local-apk/' + UPDATE_APK_SHA + '/test.apk', headers: { range: 'bytes=290-299' } },
  { name: 'update local file json', method: 'GET', url: '/api/v1/system/update/local/update.json' },
  { name: 'update local file zip', method: 'GET', url: '/api/v1/system/update/local/pkg/app.zip' },
  { name: 'update local file zip range', method: 'GET', url: '/api/v1/system/update/local/pkg/app.zip', headers: { range: 'bytes=0-9' } },
  { name: 'update local file missing', method: 'GET', url: '/api/v1/system/update/local/nope.bin' },
  { name: 'update local file traversal', method: 'GET', url: '/api/v1/system/update/local/..%2Fsettings.json' },

  // ------------------------------------------------------------------ P2a-T4 第三片（/update/rollback + Job 状态 + boot.json）
  { name: 'update rollback wrong scope', method: 'POST', url: '/api/v1/system/update/rollback', headers: { authorization: FR } },
  { name: 'update rollback first', method: 'POST', url: '/api/v1/system/update/rollback', headers: { authorization: A }, before: writeVersionFixtures },
  { name: 'update status after rollback', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'update rollback wrap to D009', method: 'POST', url: '/api/v1/system/update/rollback', headers: { authorization: A } },
  { name: 'update status after wrap', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'update cancel after rollback', method: 'POST', url: '/api/v1/system/update/cancel', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'update rollback only one version', method: 'POST', url: '/api/v1/system/update/rollback', headers: { authorization: A }, before: breakVersions },
  { name: 'update status after failed rollback', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'update config after rollback', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A } },

  // ------------------------------------------------------------------ P2a-T4 第四片（/update/offline 离线包导入：ed25519 验签 + 组装 + 校验）
  { name: 'update offline wrong scope', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: FR, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-good' }) },
  { name: 'update offline missing name', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'update offline name too long', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'n'.repeat(201) }) },
  { name: 'update offline empty name', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '' }), before: writeOfflineFixtures },
  { name: 'update offline not exist', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'nope' }) },
  { name: 'update offline nosig', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-nosig' }) },
  { name: 'update offline badjson', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-badjson' }) },
  { name: 'update offline nokey', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-nokey' }) },
  { name: 'update offline badsig', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-badsig' }) },
  { name: 'update offline badstruct', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-badstruct' }) },
  { name: 'update offline noserver', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-noserver' }) },
  { name: 'update offline nofiles', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-nofiles' }) },
  { name: 'update offline badversionsig', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-badversionsig' }) },
  { name: 'update offline mismatch', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-mismatch' }) },
  { name: 'update offline missingfile', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-missingfile' }) },
  { name: 'update offline badhash', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-badhash' }) },
  { name: 'update offline evilpath', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-evilpath' }) },
  { name: 'update offline reserved', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-reserved' }) },
  { name: 'update offline ok', method: 'POST', url: '/api/v1/system/update/offline', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'pkg-good' }) },
  { name: 'update status after offline', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'update config after offline', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A }, normKeys: ['mtime'] },

  // ------------------------------------------------------------------ P2a-T4 第五片（/update/check：mock HTTP 45917 + 缓存/失败 memo/双通道/本地 APK）
  { name: 'update check restricted server 403', method: 'GET', url: '/api/v1/system/update/check', headers: { authorization: FR } },
  { name: 'update check bad component', method: 'GET', url: '/api/v1/system/update/check?component=web', headers: { authorization: A } },
  { name: 'update check bad force', method: 'GET', url: '/api/v1/system/update/check?force=2', headers: { authorization: A } },
  { name: 'update check bad build', method: 'GET', url: '/api/v1/system/update/check?build=pad', headers: { authorization: A } },
  { name: 'update check set mock config', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ channel: 'stable', manifestUrls: ['http://127.0.0.1:45917/update.json'] }), before: mockPhase1Init, normKeys: ['mtime'] },
  { name: 'update check server phase1 delta', method: 'GET', url: '/api/v1/system/update/check', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check server phase1 cached', method: 'GET', url: '/api/v1/system/update/check', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check server force phase2 full', method: 'GET', url: '/api/v1/system/update/check?force=1', headers: { authorization: A }, normKeys: ['checkedAt'], before: mockPhase2 },
  { name: 'update check server phase2 cached', method: 'GET', url: '/api/v1/system/update/check', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check client pc has update', method: 'GET', url: '/api/v1/system/update/check?component=client_pc&current=1.0.0', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check client pc up to date', method: 'GET', url: '/api/v1/system/update/check?component=client_pc&current=2.0.0', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check client pc restricted account', method: 'GET', url: '/api/v1/system/update/check?component=client_pc&current=1.0.0', headers: { authorization: FR }, normKeys: ['checkedAt'] },
  { name: 'update check client android local apk', method: 'GET', url: '/api/v1/system/update/check?component=client_android&current=1.0.0', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check client android tv fallback manifest', method: 'GET', url: '/api/v1/system/update/check?component=client_android&build=tv&current=1.0.0', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check client android photo current 2', method: 'GET', url: '/api/v1/system/update/check?component=client_android&build=photo&current=2.0.0', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check config bad404', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['http://127.0.0.1:45917/bad404/update.json'] }), normKeys: ['mtime'] },
  { name: 'update check server bad source', method: 'GET', url: '/api/v1/system/update/check?force=1', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check server failure memo', method: 'GET', url: '/api/v1/system/update/check', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check config badsig then good', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['http://127.0.0.1:45917/badsig/update.json', 'http://127.0.0.1:45917/update.json'] }), normKeys: ['mtime'] },
  { name: 'update check server verify error breaks', method: 'GET', url: '/api/v1/system/update/check?force=1', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check config contents api', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['http://127.0.0.1:45917/contents@@release/update.json?ref=main'] }), normKeys: ['mtime'] },
  { name: 'update check server contents api', method: 'GET', url: '/api/v1/system/update/check?force=1', headers: { authorization: A }, normKeys: ['checkedAt'] },
  { name: 'update check config legacy sig', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ manifestUrls: ['http://127.0.0.1:45917/legacy/update.json'] }), normKeys: ['mtime'] },
  { name: 'update check server legacy sig', method: 'GET', url: '/api/v1/system/update/check?force=1', headers: { authorization: A }, normKeys: ['checkedAt'] },

  // ------------------------------------------------------------------ P2a-T4 第六片（/update/install：下载器 + 组装 + 全量交接）
  { name: 'update install restricted 403', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: FR, 'content-type': JSON_CT }, body: '{}' },
  { name: 'update install bad mode', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mode: 'bogus' }) },
  { name: 'update install set config + fixtures', method: 'PUT', url: '/api/v1/system/update/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ channel: 'stable', manifestUrls: ['http://127.0.0.1:45917/install/update.json'] }), before: installFixtures, normKeys: ['mtime'] },
  { name: 'update install no update idle', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ force: true }), waitJob: true, normKeys: ['startedAt', 'updatedAt', 'speed'] },
  { name: 'update install delta unavailable manual fail', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ force: true, mode: 'delta' }), before: installPhaseFull, waitJob: true, normKeys: ['startedAt', 'updatedAt', 'speed'] },
  { name: 'update install full skipped ready', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ force: true, mode: 'full' }), waitJob: true, normKeys: ['startedAt', 'updatedAt', 'speed'] },
  { name: 'update install delta success', method: 'POST', url: '/api/v1/system/update/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ force: true, mode: 'auto' }), before: installPhaseDelta, waitJob: true, normKeys: ['startedAt', 'updatedAt', 'speed'] },
  { name: 'update after install status', method: 'GET', url: '/api/v1/system/update/status', headers: { authorization: A }, normKeys: ['startedAt', 'updatedAt', 'speed'] },
  { name: 'update after install config', method: 'GET', url: '/api/v1/system/update/config', headers: { authorization: A }, normKeys: ['mtime'] },

  // ------------------------------------------------------------------ P2a-T5（integrations Webhook + ai-access CLI 接入）
  { name: 'integration webhook create invalid url', method: 'POST', url: '/api/v1/integration/webhooks', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'ftp://example.com/hook', events: ['task.done'] }) },
  { name: 'integration webhook create missing events', method: 'POST', url: '/api/v1/integration/webhooks', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'http://127.0.0.1:45917/hook/ok' }) },
  // 避开秒界：两个 webhook 在同一秒内创建，SQLite 按 rowid 稳定 tie-break，避免 TS/Rust 跨秒导致列表顺序偶发不一致
  { name: 'integration webhook create ok', method: 'POST', url: '/api/v1/integration/webhooks', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'http://127.0.0.1:45917/hook/ok', events: ['*'], secret: 'secret-123456' }), normKeys: ['id', 'createdAt'], before: waitFreshSecond },
  { name: 'integration webhook create failing target', method: 'POST', url: '/api/v1/integration/webhooks', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'http://127.0.0.1:45917/hook/fail', events: ['task.done', 'custom'], secret: 'secret-abcdef' }), normKeys: ['id', 'createdAt'] },
  { name: 'integration webhook list', method: 'GET', url: '/api/v1/integration/webhooks', headers: { authorization: A }, normKeys: ['id', 'createdAt'] },
  { name: 'integration webhook remove unknown', method: 'POST', url: '/api/v1/integration/webhooks/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-hook' }) },
  { name: 'integration webhook test unknown', method: 'POST', url: '/api/v1/integration/webhooks/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-hook' }) },
  { name: 'integration emit task.done', method: 'POST', url: '/api/v1/integration/emit', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ event: 'task.done', payload: { n: 1 } }) },
  { name: 'integration emit custom', method: 'POST', url: '/api/v1/integration/emit', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ event: 'custom' }) },
  { name: 'integration deliveries filter unknown', method: 'GET', url: '/api/v1/integration/deliveries?hookId=no-such-hook', headers: { authorization: A } },
  { name: 'ai-access status', method: 'GET', url: '/api/v1/ai-access/status', headers: { authorization: A }, normKeys: ['node', 'cliScript'] },
  { name: 'ai-access install non-admin 403', method: 'POST', url: '/api/v1/ai-access/install', headers: { authorization: SW, 'content-type': JSON_CT }, body: '{}' },
  { name: 'ai-access install admin', method: 'POST', url: '/api/v1/ai-access/install', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ token: 'tok-123' }), normKeys: ['node'] },
  { name: 'ai-access status after install', method: 'GET', url: '/api/v1/ai-access/status', headers: { authorization: A }, normKeys: ['node', 'cliScript'] },

  // ------------------------------------------------------------------ P2b-T6 S1（auth 登录 / bootstrap / me / device / /device 页）
  { name: 'auth bootstrap status before', method: 'GET', url: '/api/v1/auth/bootstrap', headers: {} },
  { name: 'auth me admin', method: 'GET', url: '/api/v1/auth/me', headers: { authorization: A } },
  { name: 'auth me no token', method: 'GET', url: '/api/v1/auth/me', headers: {} },
  { name: 'auth bootstrap bad username', method: 'POST', url: '/api/v1/auth/bootstrap', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'ab', password: 'password123' }) },
  { name: 'auth bootstrap create admin', method: 'POST', url: '/api/v1/auth/bootstrap', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin1', password: 'password123' }), normKeys: ['id', 'createdAt'], capture: { adminId: 'id' } },
  { name: 'auth bootstrap again conflict', method: 'POST', url: '/api/v1/auth/bootstrap', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin2', password: 'password123' }) },
  { name: 'auth bootstrap status after', method: 'GET', url: '/api/v1/auth/bootstrap', headers: {} },
  { name: 'auth login missing password', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin1' }) },
  { name: 'auth login unknown user', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'nobody', password: 'whatever123' }) },
  { name: 'auth login wrong password', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin1', password: 'wrongpass1' }) },
  { name: 'auth login ok', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin1', password: 'password123' }), normKeys: ['token', 'id'] },
  { name: 'auth device code create', method: 'POST', url: '/api/v1/auth/device/code', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ deviceName: 'TV' }), normKeys: ['code', 'userCode', 'expiresAt', 'verifyUrl'] },
  { name: 'auth device status unknown', method: 'GET', url: '/api/v1/auth/device/status?code=ABCDEF', headers: {} },
  { name: 'auth device cancel unknown', method: 'POST', url: '/api/v1/auth/device/cancel', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ code: 'ABCDEF' }) },
  { name: 'auth device approve unknown', method: 'POST', url: '/api/v1/auth/device/approve', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'ABCDEF' }) },
  { name: 'auth device approve no auth', method: 'POST', url: '/api/v1/auth/device/approve', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ code: 'ABCDEF' }) },
  { name: 'auth device page', method: 'GET', url: '/device', headers: {} },

  // ------------------------------------------------------------------ P2b-T6 S2（账号用户管理 / 策略 / 事件记录）
  { name: 'account create user1', method: 'POST', url: '/api/v1/accounts/users/create', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ username: ' user1 ', password: 'pass12345', scopes: ['files:read', 'video:read'], phone: ' 13800000000 ', remark: ' hello ' }), normKeys: ['id', 'createdAt'], capture: { uid1: 'id' } },
  { name: 'account create user2', method: 'POST', url: '/api/v1/accounts/users/create', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user2', password: 'pass22345' }), normKeys: ['id', 'createdAt'], capture: { uid2: 'id' } },
  { name: 'account create duplicate username', method: 'POST', url: '/api/v1/accounts/users/create', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ username: 'admin1', password: 'pass32345' }) },
  { name: 'account list users', method: 'GET', url: '/api/v1/accounts/users', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastLoginAt'] },
  { name: 'account policy get user1', method: 'GET', url: '/api/v1/accounts/users/policy?uid={{cap:uid1}}', headers: { authorization: A }, normKeys: ['uid'] },
  { name: 'account policy set user1', method: 'POST', url: '/api/v1/accounts/users/policy', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', allowedApps: ['files', 'video'], paths: [{ path: '/media', access: 'rw' }, { path: '/docs\\sub', actions: ['view', 'download'] }] }), normKeys: ['uid'] },
  { name: 'account policy get user1 after set', method: 'GET', url: '/api/v1/accounts/users/policy?uid={{cap:uid1}}', headers: { authorization: A }, normKeys: ['uid'] },
  { name: 'account policy set user1 escape path', method: 'POST', url: '/api/v1/accounts/users/policy', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', paths: [{ path: '/a/../b', access: 'ro' }] }), normKeys: ['uid'] },
  { name: 'account policy set allowedApps empty', method: 'POST', url: '/api/v1/accounts/users/policy', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', allowedApps: [] }), normKeys: ['uid'] },
  { name: 'account policy get user1 after apps clear', method: 'GET', url: '/api/v1/accounts/users/policy?uid={{cap:uid1}}', headers: { authorization: A }, normKeys: ['uid'] },
  { name: 'account policy get unknown user', method: 'GET', url: '/api/v1/accounts/users/policy?uid=no-such-user', headers: { authorization: A }, normKeys: ['uid'] },
  { name: 'account disable user2', method: 'POST', url: '/api/v1/accounts/users/disable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid2}}', disabled: true }) },
  { name: 'account login disabled user2', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user2', password: 'pass22345' }) },
  { name: 'account enable user2', method: 'POST', url: '/api/v1/accounts/users/disable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid2}}', disabled: false }) },
  { name: 'account login user2 after enable', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user2', password: 'pass22345' }), normKeys: ['token', 'id'] },
  { name: 'account update user1', method: 'POST', url: '/api/v1/accounts/users/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', username: 'user1b', password: 'newpass123', phone: '139', remark: 'updated', scopes: ['video:read'] }), normKeys: ['id', 'createdAt'] },
  { name: 'account update user1 duplicate name', method: 'POST', url: '/api/v1/accounts/users/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', username: 'admin1' }) },
  { name: 'account update user1 empty scopes', method: 'POST', url: '/api/v1/accounts/users/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', scopes: [] }) },
  { name: 'account login user1 old password', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'pass12345' }) },
  { name: 'account login user1 new password', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'newpass123' }), normKeys: ['token', 'id'] },
  { name: 'account delete last admin rejected', method: 'POST', url: '/api/v1/accounts/users/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:adminId}}' }) },
  { name: 'account delete user2', method: 'POST', url: '/api/v1/accounts/users/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid2}}' }) },
  { name: 'account delete unknown', method: 'POST', url: '/api/v1/accounts/users/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-user' }) },
  { name: 'account list users final', method: 'GET', url: '/api/v1/accounts/users', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastLoginAt'] },
  { name: 'account login records uid1', method: 'GET', url: '/api/v1/accounts/users/login-records?uid={{cap:uid1}}&limit=5', headers: { authorization: A }, normKeys: ['id', 'uid', 'createdAt', 'userAgent'] },
  { name: 'account audit logs uid1 latest', method: 'GET', url: '/api/v1/accounts/users/audit-logs?uid={{cap:uid1}}&limit=1', headers: { authorization: A }, normKeys: ['id', 'uid', 'createdAt', 'userAgent'] },

  // ------------------------------------------------------------------ P2b-T6 S3（API 长期访问令牌 cnt_）
  { name: 'api token list empty', method: 'GET', url: '/api/v1/accounts/tokens?uid={{cap:uid1}}', headers: { authorization: A } },
  { name: 'api token create missing user', method: 'POST', url: '/api/v1/accounts/tokens', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: 'no-such-user', name: 'x', scopes: ['files:read'] }) },
  { name: 'api token create blank name', method: 'POST', url: '/api/v1/accounts/tokens', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', name: '   ', scopes: ['files:read'] }) },
  { name: 'api token create blank scopes', method: 'POST', url: '/api/v1/accounts/tokens', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', name: 'x', scopes: ['', '  '] }) },
  { name: 'api token create ok', method: 'POST', url: '/api/v1/accounts/tokens', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ uid: '{{cap:uid1}}', name: ' script token ', scopes: ['files:read', ' files:read ', 'video:read'], expiresInDays: 2 }), normKeys: ['token', 'id', 'createdAt', 'expiresAt'], capture: { utok: 'token', utokId: 'item.id' } },
  { name: 'api token use me', method: 'GET', url: '/api/v1/auth/me', headers: { authorization: 'Bearer {{cap:utok}}' }, normKeys: ['id'] },
  { name: 'api token use forbidden scope', method: 'GET', url: '/api/v1/accounts/users', headers: { authorization: 'Bearer {{cap:utok}}' } },
  { name: 'api token list after create', method: 'GET', url: '/api/v1/accounts/tokens?uid={{cap:uid1}}', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'expiresAt', 'lastUsedAt'] },
  { name: 'api token revoke wrong uid', method: 'POST', url: '/api/v1/accounts/tokens/revoke', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:utokId}}', uid: '{{cap:adminId}}' }) },
  { name: 'api token revoke ok', method: 'POST', url: '/api/v1/accounts/tokens/revoke', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:utokId}}', uid: '{{cap:uid1}}' }) },
  { name: 'api token use revoked', method: 'GET', url: '/api/v1/auth/me', headers: { authorization: 'Bearer {{cap:utok}}' } },
  { name: 'api token revoke again', method: 'POST', url: '/api/v1/accounts/tokens/revoke', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:utokId}}', uid: '{{cap:uid1}}' }) },
  { name: 'api token list revoked', method: 'GET', url: '/api/v1/accounts/tokens?uid={{cap:uid1}}', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'expiresAt', 'lastUsedAt'] },

  // ------------------------------------------------------------------ P2b-T6 S4（2FA TOTP setup/enable/disable + TOTP 登录）
  { name: '2fa setup unknown user', method: 'POST', url: '/api/v1/accounts/users/2fa/setup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-user' }) },
  { name: '2fa setup user1', method: 'POST', url: '/api/v1/accounts/users/2fa/setup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}' }), normKeys: ['secret', 'uri'], capture: { totpSecret: 'secret', totpCode: '@totp:totpSecret' } },
  { name: '2fa enable unknown user', method: 'POST', url: '/api/v1/accounts/users/2fa/enable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-user', code: '123456' }) },
  { name: '2fa enable wrong code', method: 'POST', url: '/api/v1/accounts/users/2fa/enable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', code: '000000' }) },
  { name: '2fa enable good code', method: 'POST', url: '/api/v1/accounts/users/2fa/enable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', code: '{{cap:totpCode}}' }) },
  { name: '2fa login without totp', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'newpass123' }) },
  { name: '2fa login wrong totp', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'newpass123', totp: '000000' }) },
  { name: '2fa login good totp', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'newpass123', totp: '{{cap:totpCode}}' }), normKeys: ['token', 'id'] },
  { name: '2fa audit log latest', method: 'GET', url: '/api/v1/accounts/users/audit-logs?uid={{cap:uid1}}&limit=1', headers: { authorization: A }, normKeys: ['id', 'uid', 'createdAt', 'userAgent'] },
  { name: '2fa disable user1', method: 'POST', url: '/api/v1/accounts/users/2fa/disable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}' }) },
  { name: '2fa login after disable', method: 'POST', url: '/api/v1/auth/login', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ username: 'user1b', password: 'newpass123' }), normKeys: ['token', 'id'] },
  { name: '2fa enable after disable without setup', method: 'POST', url: '/api/v1/accounts/users/2fa/enable', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:uid1}}', code: '123456' }) },
  { name: '2fa audit log after disable', method: 'GET', url: '/api/v1/accounts/users/audit-logs?uid={{cap:uid1}}&limit=1', headers: { authorization: A }, normKeys: ['id', 'uid', 'createdAt', 'userAgent'] },

  // ------------------------------------------------------------------ P2b-T6 S5（IP 黑名单：add/list/remove + 拦截）
  { name: 'ip list empty', method: 'GET', url: '/api/v1/security/ip/list', headers: { authorization: A } },
  { name: 'ip add invalid text', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: 'not-an-ip' }) },
  { name: 'ip add invalid cidr', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '10.0.0.0/abc' }) },
  { name: 'ip add exact trimmed', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: ' 10.0.0.1 ' }) },
  { name: 'ip add duplicate', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '10.0.0.1' }) },
  { name: 'ip list one', method: 'GET', url: '/api/v1/security/ip/list', headers: { authorization: A }, normKeys: ['createdAt'] },
  { name: 'ip add cidr', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '10.0.0.0/8' }) },
  { name: 'ip list two', method: 'GET', url: '/api/v1/security/ip/list', headers: { authorization: A }, normKeys: ['createdAt'] },
  { name: 'ip remove untrimmed miss', method: 'POST', url: '/api/v1/security/ip/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: ' 10.0.0.1 ' }) },
  { name: 'ip list after untrimmed remove', method: 'GET', url: '/api/v1/security/ip/list', headers: { authorization: A }, normKeys: ['createdAt'] },
  { name: 'ip remove exact', method: 'POST', url: '/api/v1/security/ip/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '10.0.0.1' }) },
  { name: 'ip remove cidr', method: 'POST', url: '/api/v1/security/ip/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '10.0.0.0/8' }) },
  { name: 'ip list empty again', method: 'GET', url: '/api/v1/security/ip/list', headers: { authorization: A } },
  // ------------------------------------------------------------------ P2b-T7 sync（jobs / tasks / versions）
  { name: 'sync diff ok', method: 'GET', url: '/api/v1/sync/diff?source=syncsrc&target=syncdst', headers: { authorization: A }, before: syncFixtures },
  { name: 'sync diff escape', method: 'GET', url: '/api/v1/sync/diff?source=..%2Fescape&target=syncsrc', headers: { authorization: A } },
  { name: 'sync run target missing', method: 'POST', url: '/api/v1/sync/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ source: 'syncsrc', target: 'syncrun1' }), normKeys: ['id'], capture: { syncJobId1: 'id' } },
  { name: 'sync jobs list one', method: 'GET', url: '/api/v1/sync/jobs', headers: { authorization: A }, normKeys: ['id', 'createdAt'] },
  { name: 'sync run same skipped', method: 'POST', url: '/api/v1/sync/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ source: 'syncsrc', target: 'syncrun1' }), normKeys: ['id'] },
  { name: 'sync run rename conflict', method: 'POST', url: '/api/v1/sync/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ source: 'syncsrc', target: 'syncdst', policy: 'rename' }), normKeys: ['id'] },
  { name: 'sync run skip conflict', method: 'POST', url: '/api/v1/sync/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ source: 'syncsrc', target: 'syncdst', policy: 'skip' }), before: resetSyncConflictFile, normKeys: ['id'], capture: { conflictJob1: 'id' } },
  { name: 'sync conflicts by job', method: 'GET', url: '/api/v1/sync/conflicts?jobId={{cap:conflictJob1}}', headers: { authorization: A }, normKeys: ['id', 'jobId', 'createdAt'], capture: { conflictId1: 'items.0.id' } },
  { name: 'sync resolve unknown', method: 'POST', url: '/api/v1/sync/conflicts/resolve', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-conflict', action: 'source' }) },
  { name: 'sync resolve source', method: 'POST', url: '/api/v1/sync/conflicts/resolve', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:conflictId1}}', action: 'source' }) },
  { name: 'sync conflicts after resolve', method: 'GET', url: '/api/v1/sync/conflicts?jobId={{cap:conflictJob1}}', headers: { authorization: A }, normKeys: ['id', 'jobId', 'createdAt'] },
  { name: 'sync conflict job2', method: 'POST', url: '/api/v1/sync/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ source: 'syncsrc', target: 'syncdst', policy: 'skip' }), before: resetSyncConflictFile, normKeys: ['id'], capture: { conflictJob2: 'id' } },
  { name: 'sync conflicts job2', method: 'GET', url: '/api/v1/sync/conflicts?jobId={{cap:conflictJob2}}', headers: { authorization: A }, normKeys: ['id', 'jobId', 'createdAt'], capture: { conflictId2: 'items.0.id' } },
  { name: 'sync resolve target', method: 'POST', url: '/api/v1/sync/conflicts/resolve', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:conflictId2}}', action: 'target' }) },
  { name: 'sync conflicts job2 resolved', method: 'GET', url: '/api/v1/sync/conflicts?jobId={{cap:conflictJob2}}', headers: { authorization: A }, normKeys: ['id', 'jobId', 'createdAt'] },

  // ---- sync tasks
  { name: 'sync tasks list empty', method: 'GET', url: '/api/v1/sync/tasks', headers: { authorization: A } },
  { name: 'sync task upsert missing fields', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ localDir: 'syncsrc', remoteDir: 'syncver' }) },
  { name: 'sync task upsert escape', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ deviceId: 'd1', localDir: 'syncsrc', remoteDir: '../escape' }) },
  { name: 'sync task upsert create task1', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ name: ' 测试任务 ', deviceId: 'dev1', deviceName: '设备一', mode: 'bidirectional', localDir: 'syncsrc', remoteDir: 'syncver', include: ['*.txt'], exclude: ['secret/**'], includeRemote: ['**/*.txt', '!keep.log'], excludeRemote: ['skip.tmp'], filterConfig: { excludeHidden: true, excludeExtensions: ['.bak', 'TMP'] }, syncConfig: { realtime: true, intervalMinutes: 5, conflictStrategy: 'prefer_newer', deleteExtra: false, versioning: { enabled: true, keepCount: 2, keepDays: 30, maxTotalMB: 10 } } }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { syncTaskId: 'id' } },
  { name: 'sync task list clientA', method: 'GET', url: '/api/v1/sync/tasks', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'sync task list clientB', method: 'GET', url: '/api/v1/sync/tasks', headers: { authorization: A, 'x-colanas-client': 'client-B' } },
  { name: 'sync task update preserve', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:syncTaskId}}', name: '改名', deviceId: 'dev1', deviceName: '设备一改', mode: 'download_only', localDir: 'syncsrc', remoteDir: 'syncver', include: ['*.txt'], exclude: [] }), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'sync task update unknown', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: 'no-such-task', deviceId: 'dev1', localDir: 'syncsrc', remoteDir: 'syncver' }) },
  { name: 'sync task create planTask', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ name: 'plan', deviceId: 'dev2', mode: 'bidirectional', localDir: 'syncsrc', remoteDir: 'syncver', includeRemote: ['**/*.txt', '!keep.log'], excludeRemote: ['tmp/**'], syncConfig: { conflictStrategy: 'manual', deleteExtra: true, versioning: { enabled: true, keepCount: 2, keepDays: 30, maxTotalMB: 10 } } }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { planTaskId: 'id' } },
  { name: 'sync task create repTask', method: 'POST', url: '/api/v1/sync/tasks/upsert', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ name: 'report', deviceId: 'dev3', deviceName: '报表机', mode: 'bidirectional', localDir: 'syncsrc', remoteDir: 'syncrep' }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { repTaskId: 'id' } },
  { name: 'sync status unknown', method: 'POST', url: '/api/v1/sync/status', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: 'no-such-task', status: 'paused' }) },
  { name: 'sync status pause task1', method: 'POST', url: '/api/v1/sync/status', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:syncTaskId}}', status: 'paused' }) },
  { name: 'sync probe ok', method: 'POST', url: '/api/v1/sync/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ remoteDir: 'syncver' }) },
  { name: 'sync probe missing', method: 'POST', url: '/api/v1/sync/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ remoteDir: 'nonexistent_dir_xyz' }) },
  { name: 'sync probe escape', method: 'POST', url: '/api/v1/sync/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ remoteDir: '../escape' }) },
  { name: 'sync mkdir ok', method: 'POST', url: '/api/v1/sync/mkdir', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', path: 'sub/newdir' }) },
  { name: 'sync mkdir escape', method: 'POST', url: '/api/v1/sync/mkdir', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', path: '../evil' }) },
  { name: 'sync preview ok', method: 'POST', url: '/api/v1/sync/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ remoteDir: 'syncver', include: ['**/*.txt'], exclude: ['**/deep.txt'], filterConfig: { excludeHidden: true } }) },
  { name: 'sync preview escape', method: 'POST', url: '/api/v1/sync/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ remoteDir: '../escape' }) },
  { name: 'sync claim legacy none', method: 'POST', url: '/api/v1/sync/device/claimLegacy', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ deviceId: 'unknown-device' }) },  { name: 'sync plan basic', method: 'POST', url: '/api/v1/sync/plan', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', local: [{ path: 'doc.txt', size: 2, mtimeMs: SYNC_FIXED_MS }, { path: 'sub/deep.txt', size: 9, mtimeMs: SYNC_FIXED_MS }, { path: 'localonly.txt', size: 1, mtimeMs: SYNC_FIXED_MS }, { path: 'localonly2.log', size: 1, mtimeMs: SYNC_FIXED_MS }] }), normKeys: ['taskId', 'mtimeMs', 'remoteMtimeMs'] },
  { name: 'sync plan baseline', method: 'POST', url: '/api/v1/sync/plan', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', local: [{ path: 'doc.txt', size: 2, mtimeMs: SYNC_FIXED_MS }, { path: 'sub/deep.txt', size: 9, mtimeMs: SYNC_FIXED_MS }], baseline: [{ path: 'doc.txt', size: 2, mtimeMs: SYNC_FIXED_MS }, { path: 'sub/deep.txt', size: 5, mtimeMs: SYNC_FIXED_MS }, { path: 'newremote.txt', size: 3, mtimeMs: SYNC_FIXED_MS }, { path: 'onlybase.txt', size: 1, mtimeMs: SYNC_FIXED_MS }] }), normKeys: ['taskId', 'mtimeMs', 'remoteMtimeMs'] },
  { name: 'sync plan unknown task', method: 'POST', url: '/api/v1/sync/plan', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: 'no-such-task', local: [] }) },

  // ---- sync report / runs
  { name: 'sync report failed', method: 'POST', url: '/api/v1/sync/report', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:repTaskId}}', applied: [{ path: 'r1.txt', kind: 'upload', ok: true }, { path: 'r2.txt', kind: 'upload', ok: false }, { path: 'r1.txt', kind: 'conflict', ok: true }, { path: 'rr', kind: 'deleteRemote', ok: true }], bytes: 7, error: 'boom' }), normKeys: ['runId'] },
  { name: 'sync runs by repTask', method: 'GET', url: '/api/v1/sync/runs?taskId={{cap:repTaskId}}&limit=5', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'taskId', 'finishedAt'] },
  { name: 'sync report partial task1', method: 'POST', url: '/api/v1/sync/report', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:syncTaskId}}', applied: [{ path: 'c', kind: 'conflict', ok: true }] }), normKeys: ['runId'] },
  { name: 'sync runs by task1', method: 'GET', url: '/api/v1/sync/runs?taskId={{cap:syncTaskId}}&limit=5', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'taskId', 'finishedAt'] },
  { name: 'sync report unknown task', method: 'POST', url: '/api/v1/sync/report', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: 'no-such-task' }) },

  // ---- sync versions
  { name: 'sync versions list empty', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' } },
  { name: 'sync version restore unknown', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: 'no-such-version' }) },
  { name: 'sync version restore unknown task', method: 'POST', url: '/api/v1/sync/tasks/no-such-task/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: 'x' }) },
  { name: 'sync deleteRemote keep.log', method: 'POST', url: '/api/v1/sync/deleteRemote', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', paths: ['keep.log'] }) },
  { name: 'sync versions list after delete', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'], capture: { ver1: 'items.0.id' } },
  { name: 'sync version restore v1', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:ver1}}' }) },
  { name: 'sync version restore overwrite snapshot', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:ver1}}' }), normKeys: ['snapshotId'] },
  { name: 'sync versions list two', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'], capture: { ver2New: 'items.0.id', ver1Old: 'items.1.id' } },
  { name: 'sync versions page1', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions?limit=1', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs', 'next'], capture: { verCursor: 'next' } },
  { name: 'sync versions page2', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions?limit=1&cursor={{cap:verCursor}}', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'] },
  { name: 'sync version delete one', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/delete', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ ids: ['{{cap:ver1Old}}'] }) },
  { name: 'sync version delete empty ids', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/delete', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ ids: [] }) },
  { name: 'sync version clear', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/clear', headers: { authorization: A, 'x-colanas-client': 'client-A' } },
  { name: 'sync versions list cleared', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' } },
  { name: 'sync prune cycle A delete', method: 'POST', url: '/api/v1/sync/deleteRemote', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', paths: ['keep.log'] }) },
  { name: 'sync prune cycle A list', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'], capture: { verA: 'items.0.id' } },
  { name: 'sync prune cycle A restore', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:verA}}' }) },
  { name: 'sync prune cycle B delete', method: 'POST', url: '/api/v1/sync/deleteRemote', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', paths: ['keep.log'] }) },
  { name: 'sync prune cycle B list', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'], capture: { verB: 'items.0.id' } },
  { name: 'sync prune cycle B restore', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:verB}}' }) },
  { name: 'sync prune cycle C delete', method: 'POST', url: '/api/v1/sync/deleteRemote', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ taskId: '{{cap:planTaskId}}', paths: ['keep.log'] }) },
  { name: 'sync version prune', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/prune', headers: { authorization: A, 'x-colanas-client': 'client-A' } },
  { name: 'sync versions list after prune', method: 'GET', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'], capture: { verC: 'items.0.id' } },
  { name: 'sync version restore escape toPath', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:verC}}', toPath: '../evil' }) },
  { name: 'sync version restore toPath custom', method: 'POST', url: '/api/v1/sync/tasks/{{cap:planTaskId}}/versions/restore', headers: { authorization: A, 'content-type': JSON_CT, 'x-colanas-client': 'client-A' }, body: JSON.stringify({ id: '{{cap:verC}}', toPath: 'restored/keep2.log' }) },
  { name: 'sync overwrite hook chunk', method: 'POST', url: '/api/v1/files/chunk?path=syncver%2Fdoc.txt&index=0&total=1', headers: { authorization: A, 'content-type': 'application/octet-stream' }, body: Buffer.from('X') },
  { name: 'sync overwrite hook merge', method: 'POST', url: '/api/v1/files/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'syncver/doc.txt', total: 1, size: 1, hash: require('crypto').createHash('sha256').update('X').digest('hex') }) },  { name: 'sync overwrite hook versions', method: 'GET', url: '/api/v1/sync/tasks/{{cap:syncTaskId}}/versions', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['id', 'createdAt', 'mtimeMs'] },
  { name: 'sync summary', method: 'POST', url: '/api/v1/sync/summary', headers: { authorization: A, 'x-colanas-client': 'client-A' }, normKeys: ['lastRunAt'] },
// ------------------------------------------------------------------ P2b-T8 rss
  { name: 'rss feeds list empty', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A } },
  { name: 'rss add missing url xml', method: 'POST', url: '/api/v1/rss/feeds', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'rss add invalid url', method: 'POST', url: '/api/v1/rss/feeds', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'not a url' }) },
  { name: 'rss add url feed', method: 'POST', url: '/api/v1/rss/feeds', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'https://rss.example.com:8080/path/verylongpathname1234567890?token=secret', savePath: ' /media/dl ', immediate: false }), normKeys: ['id', 'createdAt'], capture: { rssFeedUrlId: 'id' } },
  { name: 'rss feeds list one', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastFetch'] },
  { name: 'rss add inline xml feed', method: 'POST', url: '/api/v1/rss/feeds', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ xml: RSS_XML_A }), before: () => busyWait(1100), normKeys: ['id', 'createdAt'], capture: { rssFeedXmlId: 'id' } },
  { name: 'rss items all feedA', method: 'GET', url: '/api/v1/rss/items', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss items by feed pending limit', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedXmlId}}&state=Pending&limit=2', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss items confirmed empty', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedXmlId}}&state=Confirmed', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss refresh inline feed no url', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedXmlId}}' }) },
  { name: 'rss refresh shared xml backfill', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedXmlId}}', xml: RSS_XML_B }) },
  { name: 'rss items after backfill', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedXmlId}}&limit=5', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss feeds list two', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastFetch'] },

  // ---- entry action / downloaded ledger
  { name: 'rss entry reject', method: 'POST', url: '/api/v1/rss/entries/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'g-1', action: 'reject' }) },
  { name: 'rss items rejected', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedXmlId}}&state=Rejected', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss entry confirm composite', method: 'POST', url: '/api/v1/rss/entries/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedXmlId}}:No Link Item', action: 'confirm' }) },
  { name: 'rss entry confirm duplicate', method: 'POST', url: '/api/v1/rss/entries/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedXmlId}}:No Link Item', action: 'confirm' }) },
  { name: 'rss entry confirm unknown', method: 'POST', url: '/api/v1/rss/entries/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-guid', action: 'confirm' }) },
  { name: 'rss downloaded list', method: 'GET', url: '/api/v1/rss/downloaded', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createTime'], capture: { rssDlId: 'items.0.id' } },
  { name: 'rss downloaded keyword hit', method: 'GET', url: '/api/v1/rss/downloaded?keyword=No%20Link', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createTime'] },
  { name: 'rss downloaded keyword miss', method: 'GET', url: '/api/v1/rss/downloaded?keyword=nomatch', headers: { authorization: A } },
  { name: 'rss downloaded by feed offset', method: 'GET', url: '/api/v1/rss/downloaded?feedId={{cap:rssFeedXmlId}}&limit=1&offset=1', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createTime'] },
  { name: 'rss redownload no seed', method: 'POST', url: '/api/v1/rss/downloaded/redownload', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssDlId}}' }) },
  { name: 'rss downloaded delete', method: 'POST', url: '/api/v1/rss/downloaded/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssDlId}}' }) },
  { name: 'rss downloaded delete again', method: 'POST', url: '/api/v1/rss/downloaded/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssDlId}}' }) },
  { name: 'rss entry confirm again', method: 'POST', url: '/api/v1/rss/entries/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedXmlId}}:No Link Item', action: 'confirm' }) },
  { name: 'rss downloaded clear', method: 'POST', url: '/api/v1/rss/downloaded/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'rss downloaded list empty', method: 'GET', url: '/api/v1/rss/downloaded', headers: { authorization: A } },

  // ---- feed auto-download / settings
  { name: 'rss feed auto-download off', method: 'POST', url: '/api/v1/rss/feeds/auto-download', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedUrlId}}', enabled: false }) },
  { name: 'rss feeds list after auto off', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastFetch'] },
  { name: 'rss add empty xml feed', method: 'POST', url: '/api/v1/rss/feeds', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ xml: '<rss><channel><title>空源</title></channel></rss>' }), before: () => busyWait(1100), normKeys: ['id', 'createdAt'], capture: { rssFeedEmptyId: 'id' } },
  { name: 'rss settings unknown feed', method: 'POST', url: '/api/v1/rss/feeds/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-feed', autoDownload: true }) },
  { name: 'rss settings autoDownload true empty', method: 'POST', url: '/api/v1/rss/feeds/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedEmptyId}}', autoDownload: true }) },
  { name: 'rss settings immediate false', method: 'POST', url: '/api/v1/rss/feeds/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedEmptyId}}', immediate: false }) },
  { name: 'rss refresh shared xml into empty feed', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedEmptyId}}', xml: RSS_XML_C }) },
  { name: 'rss refresh same xml skipped', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedEmptyId}}', xml: RSS_XML_C }) },
  { name: 'rss items empty feed now one', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedEmptyId}}', headers: { authorization: A }, normKeys: ['feedId'] },
  { name: 'rss feeds list three', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastFetch'] },
  { name: 'rss refresh unknown feed', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-feed', xml: RSS_XML_C }) },
  { name: 'rss refresh invalid url', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'not a url' }) },
  { name: 'rss refresh ftp url', method: 'POST', url: '/api/v1/rss/feeds/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: 'ftp://example.com/rss' }) },

  // ---- rules
  { name: 'rss rules list empty', method: 'GET', url: '/api/v1/rss/rules', headers: { authorization: A } },
  { name: 'rss rule invalid regex', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ feedId: '{{cap:rssFeedXmlId}}', titleRegex: '[' }) },
  { name: 'rss rule unknown feed', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ feedId: 'no-such-feed', titleRegex: '.*' }) },
  { name: 'rss rule create', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ feedId: '{{cap:rssFeedXmlId}}', titleRegex: 'show|movie' }) },
  { name: 'rss rules list one', method: 'GET', url: '/api/v1/rss/rules', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createdAt', 'lastRunAt'], capture: { rssRuleId: 'items.0.id' } },
  { name: 'rss rule update unknown', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-rule', feedId: '{{cap:rssFeedXmlId}}', titleRegex: 'x' }) },
  { name: 'rss rule update disable', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}', feedId: '{{cap:rssFeedXmlId}}', titleRegex: 'show|movie', enabled: false }) },
  { name: 'rss rules list disabled', method: 'GET', url: '/api/v1/rss/rules', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createdAt', 'lastRunAt'] },
  { name: 'rss rule enable again', method: 'POST', url: '/api/v1/rss/rules/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}', feedId: '{{cap:rssFeedXmlId}}', titleRegex: 'show|movie', enabled: true }) },
  { name: 'rss rule run first', method: 'POST', url: '/api/v1/rss/rules/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}' }) },
  { name: 'rss rule run again', method: 'POST', url: '/api/v1/rss/rules/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}' }) },
  { name: 'rss rules list after run', method: 'GET', url: '/api/v1/rss/rules', headers: { authorization: A }, normKeys: ['id', 'feedId', 'createdAt', 'lastRunAt'] },
  { name: 'rss rule run unknown', method: 'POST', url: '/api/v1/rss/rules/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'no-such-rule' }) },

  // ---- remove feeds / rule delete
  { name: 'rss remove url feed', method: 'POST', url: '/api/v1/rss/feeds/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedUrlId}}' }) },
  { name: 'rss remove empty feed cascade', method: 'POST', url: '/api/v1/rss/feeds/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssFeedEmptyId}}' }) },
  { name: 'rss items removed feed empty', method: 'GET', url: '/api/v1/rss/items?feedId={{cap:rssFeedEmptyId}}', headers: { authorization: A } },
  { name: 'rss rule delete', method: 'POST', url: '/api/v1/rss/rules/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}' }) },
  { name: 'rss rule run deleted', method: 'POST', url: '/api/v1/rss/rules/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:rssRuleId}}' }) },
  { name: 'rss rules list empty final', method: 'GET', url: '/api/v1/rss/rules', headers: { authorization: A } },
  { name: 'rss feeds list final', method: 'GET', url: '/api/v1/rss/feeds', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastFetch'] },

  // ---- discover 域
  { name: 'discover video source list', method: 'POST', url: '/api/v1/video/source/list', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}', before: discoverFixtures },
  { name: 'discover meta seeded default', method: 'GET', url: '/api/v1/discover/meta', headers: { authorization: A } },
  { name: 'discover meta seeded libB', method: 'GET', url: '/api/v1/discover/meta?libraryId=libB', headers: { authorization: A } },
  { name: 'discover meta seeded limit 1', method: 'GET', url: '/api/v1/discover/meta?limit=1', headers: { authorization: A } },
  { name: 'discover scrape libA', method: 'POST', url: '/api/v1/discover/scrape', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'libA' }) },
  { name: 'discover scrape libB', method: 'POST', url: '/api/v1/discover/scrape', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'libB' }) },
  { name: 'discover scrape unknown lib', method: 'POST', url: '/api/v1/discover/scrape', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nolib' }) },
  { name: 'discover douban settings initial', method: 'GET', url: '/api/v1/discover/douban/settings', headers: { authorization: A } },
  { name: 'discover douban settings set', method: 'POST', url: '/api/v1/discover/douban/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cookie: 'ck=abc' }) },
  { name: 'discover douban settings get after', method: 'GET', url: '/api/v1/discover/douban/settings', headers: { authorization: A } },
  { name: 'discover douban settings blank', method: 'POST', url: '/api/v1/discover/douban/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cookie: '   ' }) },
  { name: 'discover douban settings get blank', method: 'GET', url: '/api/v1/discover/douban/settings', headers: { authorization: A } },
  { name: 'discover douban settings clear', method: 'POST', url: '/api/v1/discover/douban/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ cookie: '' }) },
  { name: 'discover genres movie', method: 'GET', url: '/api/v1/discover/genres/movie', headers: { authorization: A } },
  { name: 'discover genres tv', method: 'GET', url: '/api/v1/discover/genres/tv', headers: { authorization: A } },
  { name: 'discover genres other', method: 'GET', url: '/api/v1/discover/genres/anime', headers: { authorization: A } },
  { name: 'discover image url', method: 'GET', url: '/api/v1/discover/image-url?path=%2Fposter%2Fabc.jpg&size=w500', headers: { authorization: A } },
  { name: 'discover image url encode default size', method: 'GET', url: '/api/v1/discover/image-url?path=%2Fa%20b.jpg%3Fx%3D1%26y%3D2', headers: { authorization: A } },
  { name: 'discover image invalid path', method: 'GET', url: '/api/v1/discover/image?path=abc', headers: { authorization: A } },
  { name: 'discover image invalid dotdot', method: 'GET', url: '/api/v1/discover/image?path=%2Fa%2F..%2Fb', headers: { authorization: A } },
  { name: 'discover image cached fixture', method: 'GET', url: '/api/v1/discover/image?path=%2Fcached.jpg&size=w342', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'discover cache stats initial', method: 'GET', url: '/api/v1/discover/cache/stats', headers: { authorization: A } },
  { name: 'discover catalog unconfigured', method: 'GET', url: '/api/v1/discover/catalog?media=tv&kind=popular&page=2', headers: { authorization: A } },
  { name: 'discover catalog invalid page', method: 'GET', url: '/api/v1/discover/catalog?page=0', headers: { authorization: A } },
  { name: 'discover search unconfigured', method: 'GET', url: '/api/v1/discover/search?q=%E6%B5%8B%E8%AF%95&page=2', headers: { authorization: A } },
  { name: 'discover search missing q', method: 'GET', url: '/api/v1/discover/search', headers: { authorization: A } },
  { name: 'discover detail unconfigured movie', method: 'GET', url: '/api/v1/discover/detail?id=550', headers: { authorization: A } },
  { name: 'discover detail unconfigured tv', method: 'GET', url: '/api/v1/discover/detail?id=1396&media=tv', headers: { authorization: A } },
  { name: 'discover detail invalid id', method: 'GET', url: '/api/v1/discover/detail?id=0', headers: { authorization: A } },
  { name: 'discover settings test unconfigured', method: 'POST', url: '/api/v1/discover/settings/test', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}', normKeys: ['elapsedMs'] },
  { name: 'discover favorites list seeded', method: 'GET', url: '/api/v1/discover/favorites', headers: { authorization: A } },
  { name: 'discover favorite set 550 downloading', method: 'POST', url: '/api/v1/discover/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 550, mediaType: 'movie', favorite: true, state: 'downloading' }) },
  { name: 'discover favorites list downloading', method: 'GET', url: '/api/v1/discover/favorites?state=downloading', headers: { authorization: A } },
  { name: 'discover favorite set 550 invalid state', method: 'POST', url: '/api/v1/discover/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 550, mediaType: 'movie', favorite: true, state: 'bad' }) },
  { name: 'discover favorites list watching', method: 'GET', url: '/api/v1/discover/favorites?state=watching', headers: { authorization: A } },
  { name: 'discover favorite set 104 tv owned', method: 'POST', url: '/api/v1/discover/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 104, mediaType: 'tv', favorite: true, state: 'owned' }) },
  { name: 'discover favorites list owned', method: 'GET', url: '/api/v1/discover/favorites?state=owned', headers: { authorization: A } },
  { name: 'discover favorite unset 550', method: 'POST', url: '/api/v1/discover/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 550, mediaType: 'movie', favorite: false }) },
  { name: 'discover favorites list after unset', method: 'GET', url: '/api/v1/discover/favorites', headers: { authorization: A } },
  { name: 'discover favorite invalid id', method: 'POST', url: '/api/v1/discover/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 0, mediaType: 'movie', favorite: true }) },
  { name: 'discover enrich no key mix', method: 'POST', url: '/api/v1/discover/douban/enrich', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mediaIds: [42, 900, 999, 42, -5, 0] }) },
  { name: 'discover enrich cached miss record', method: 'POST', url: '/api/v1/discover/douban/enrich', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mediaIds: [999] }) },
  { name: 'discover enrich empty ids', method: 'POST', url: '/api/v1/discover/douban/enrich', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mediaIds: [] }) },
  { name: 'discover douban catalog fast hot', method: 'POST', url: '/api/v1/discover/douban/catalogs/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'hot', fast: true }) },
  { name: 'discover douban catalog fast count1', method: 'POST', url: '/api/v1/discover/douban/catalogs/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'hot', count: 1, fast: true }) },
  { name: 'discover douban catalog unsupported code', method: 'POST', url: '/api/v1/discover/douban/catalogs/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'nope', fast: true }) },
  { name: 'discover douban catalog unsupported tv', method: 'POST', url: '/api/v1/discover/douban/catalogs/tv', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'showing', fast: true }) },
  { name: 'discover douban catalog kind fallback movie', method: 'POST', url: '/api/v1/discover/douban/catalogs/foo', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'hot', count: 1, fast: true }) },
  { name: 'discover snapshots list', method: 'GET', url: '/api/v1/discover/catalog/snapshots', headers: { authorization: A }, normKeys: ['ageSec'] },
  { name: 'discover snapshots prune', method: 'POST', url: '/api/v1/discover/catalog/prune', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'discover snapshots list after prune', method: 'GET', url: '/api/v1/discover/catalog/snapshots', headers: { authorization: A }, normKeys: ['ageSec'] },
  { name: 'discover settings save mock', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: ' key-123 ', baseUrl: TMDB_MOCK + '///', language: 'en-US', imageBase: TMDB_IMG + '/', ratingProvider: 'tmdb' }) },
  { name: 'discover settings get after mock save', method: 'GET', url: '/api/v1/discover/settings', headers: { authorization: A } },
  { name: 'discover settings test mock', method: 'POST', url: '/api/v1/discover/settings/test', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}', normKeys: ['elapsedMs'] },
  { name: 'discover catalog mock trending', method: 'GET', url: '/api/v1/discover/catalog?media=movie&kind=trending&page=1', headers: { authorization: A }, normKeys: ['snapshotAt'] },
  { name: 'discover catalog mock filtered', method: 'GET', url: '/api/v1/discover/catalog?media=movie&genre=28%2C%2012&year=2024&page=2', headers: { authorization: A }, normKeys: ['snapshotAt'] },
  { name: 'discover catalog mock multi language', method: 'GET', url: '/api/v1/discover/catalog?media=movie&language=ja,en&page=1', headers: { authorization: A }, normKeys: ['snapshotAt'] },
  { name: 'discover settings set bad base', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'key-123', baseUrl: TMDB_BAD }) },
  { name: 'discover catalog mock failure', method: 'GET', url: '/api/v1/discover/catalog?media=movie&kind=upcoming&page=1', headers: { authorization: A } },
  { name: 'discover search mock failure', method: 'GET', url: '/api/v1/discover/search?q=abc', headers: { authorization: A } },
  { name: 'discover settings restore mock', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'key-123', baseUrl: TMDB_MOCK }) },
  { name: 'discover search mock success', method: 'GET', url: '/api/v1/discover/search?q=%E6%B5%8B%E8%AF%95&media=movie&page=2', headers: { authorization: A } },
  { name: 'discover search spaces', method: 'GET', url: '/api/v1/discover/search?q=%20%20%20', headers: { authorization: A } },
  { name: 'discover detail mock movie', method: 'GET', url: '/api/v1/discover/detail?id=550', headers: { authorization: A } },
  { name: 'discover detail mock tv', method: 'GET', url: '/api/v1/discover/detail?id=1396&media=tv', headers: { authorization: A } },
  { name: 'discover detail mock 404', method: 'GET', url: '/api/v1/discover/detail?id=999', headers: { authorization: A } },
  { name: 'discover image fetch fresh', method: 'GET', url: '/api/v1/discover/image?path=%2Ffresh.jpg&size=w500', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'discover image cached after fetch', method: 'GET', url: '/api/v1/discover/image?path=%2Ffresh.jpg&size=w500', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'discover image unavailable mock', method: 'GET', url: '/api/v1/discover/image?path=%2Fmissing.jpg&size=w500', headers: { authorization: A } },
  { name: 'discover settings rating douban', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ratingProvider: 'douban' }) },
  { name: 'discover catalog douban provider snapshot', method: 'GET', url: '/api/v1/discover/catalog?media=movie&kind=trending&page=1', headers: { authorization: A }, normKeys: ['snapshotAt'] },
  { name: 'discover settings bad base for stale', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ baseUrl: TMDB_BAD }) },
  // 2.0.5 起 Rust 对过期快照走 stale-while-revalidate：立即返回旧快照（stale=false）+ 后台刷新，
  // TS 仍同步刷新失败后才回旧数据（stale=true）；其余字段仍逐项对照，仅忽略 stale 标志。
  { name: 'discover catalog stale fallback', method: 'GET', url: '/api/v1/discover/catalog?media=movie&kind=popular&page=2', headers: { authorization: A }, normKeys: ['snapshotAt'], ignoreJsonPaths: ['$.stale'], before: seedStaleSnapshot },
  { name: 'discover settings restore final', method: 'POST', url: '/api/v1/discover/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'key-123', baseUrl: TMDB_MOCK, ratingProvider: 'tmdb' }) },
  { name: 'discover cache stats final', method: 'GET', url: '/api/v1/discover/cache/stats', headers: { authorization: A } },

  // ---- video 域第一片（P3-T3a：合集 / 智能合集 / 筛选 / 搜索）
  { name: 'video facets all', method: 'GET', url: '/api/v1/video/facets', headers: { authorization: A }, before: videoQueryFixtures },
  { name: 'video facets library', method: 'GET', url: '/api/v1/video/facets?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video facets missing library', method: 'GET', url: '/api/v1/video/facets?libraryId=no-such', headers: { authorization: A } },
  { name: 'video facets repeated libraryId bad', method: 'GET', url: '/api/v1/video/facets?libraryId=a&libraryId=b', headers: { authorization: A } },
  { name: 'video smart albums list', method: 'GET', url: '/api/v1/video/smart-albums', headers: { authorization: A } },
  { name: 'video smart album continue', method: 'GET', url: '/api/v1/video/smart-albums/items?key=continue', headers: { authorization: A } },
  { name: 'video smart album unwatched tv lib', method: 'GET', url: '/api/v1/video/smart-albums/items?key=unwatched&libraryId=vlib_tv', headers: { authorization: A } },
  { name: 'video smart album recent limit2', method: 'GET', url: '/api/v1/video/smart-albums/items?key=recent30&limit=2', headers: { authorization: A } },
  { name: 'video smart album unknown key', method: 'GET', url: '/api/v1/video/smart-albums/items?key=bogus', headers: { authorization: A } },
  { name: 'video smart album missing key', method: 'GET', url: '/api/v1/video/smart-albums/items', headers: { authorization: A } },
  { name: 'video search chinese short', method: 'GET', url: '/api/v1/video/search?q=%E6%B2%99%E4%B8%98', headers: { authorization: A } },
  { name: 'video search actor long', method: 'GET', url: '/api/v1/video/search?q=%E6%9F%90%E6%BC%94%E5%91%98', headers: { authorization: A } },
  { name: 'video search fts series', method: 'GET', url: '/api/v1/video/search?q=The.Last', headers: { authorization: A } },
  { name: 'video search fts code limit1', method: 'GET', url: '/api/v1/video/search?q=XYZ&limit=1', headers: { authorization: A } },
  { name: 'video search no match', method: 'GET', url: '/api/v1/video/search?q=zzznomatch', headers: { authorization: A } },
  { name: 'video search blank q', method: 'GET', url: '/api/v1/video/search?q=%20%20', headers: { authorization: A } },
  { name: 'video search missing q', method: 'GET', url: '/api/v1/video/search', headers: { authorization: A } },
  { name: 'video collections initial', method: 'GET', url: '/api/v1/video/collections', headers: { authorization: A } },
  { name: 'video collection items initial', method: 'GET', url: '/api/v1/video/collections/items?id=vcol1', headers: { authorization: A } },
  { name: 'video collection items missing', method: 'GET', url: '/api/v1/video/collections/items?id=nope', headers: { authorization: A } },
  { name: 'video collection items missing id schema', method: 'GET', url: '/api/v1/video/collections/items', headers: { authorization: A } },
  { name: 'video collection upsert update', method: 'POST', url: '/api/v1/video/collections/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2', name: ' 改名合集 ', description: '  新简介  ', coverItemId: 'vm3', sortOrder: '0' }), normKeys: ['updatedAt'] },
  { name: 'video collection upsert bad cover partial', method: 'POST', url: '/api/v1/video/collections/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2', name: '部分更新', coverItemId: 'vtv1' }) },
  { name: 'video collection upsert missing name', method: 'POST', url: '/api/v1/video/collections/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2' }) },
  { name: 'video collection upsert unknown id', method: 'POST', url: '/api/v1/video/collections/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol_missing', name: 'X' }) },
  { name: 'video collections after partial update', method: 'GET', url: '/api/v1/video/collections', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video collection upsert clear desc null', method: 'POST', url: '/api/v1/video/collections/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2', name: '目标合集', description: null, coverItemId: null, sortOrder: 1 }), normKeys: ['updatedAt'] },
  { name: 'video collection items set add', method: 'POST', url: '/api/v1/video/collections/items', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol1', itemIds: ['vm3', 'vtv3'], action: 'add' }) },
  { name: 'video collection items set remove', method: 'POST', url: '/api/v1/video/collections/items', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol1', itemIds: ['vtv1', 'vtv2'], action: 'remove' }) },
  { name: 'video collection items set bad action', method: 'POST', url: '/api/v1/video/collections/items', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol1', itemIds: ['vm1'], action: 'toggle' }) },
  { name: 'video collection items set missing items', method: 'POST', url: '/api/v1/video/collections/items', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol1', itemIds: [] }) },
  { name: 'video collection items set unknown col', method: 'POST', url: '/api/v1/video/collections/items', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', itemIds: ['vm1'], action: 'add' }) },
  { name: 'video collection merge self', method: 'POST', url: '/api/v1/video/collections/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'vcol1', targetId: 'vcol1' }) },
  { name: 'video collection merge missing', method: 'POST', url: '/api/v1/video/collections/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'nope', targetId: 'vcol1' }) },
  { name: 'video collection merge vcol1 into vcol2', method: 'POST', url: '/api/v1/video/collections/merge', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'vcol1', targetId: 'vcol2' }), normKeys: ['updatedAt'] },
  { name: 'video collection items after merge', method: 'GET', url: '/api/v1/video/collections/items?id=vcol2', headers: { authorization: A } },
  { name: 'video collection items source gone', method: 'GET', url: '/api/v1/video/collections/items?id=vcol1', headers: { authorization: A } },
  { name: 'video collection delete missing id body', method: 'POST', url: '/api/v1/video/collections/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video collection delete vcol2', method: 'POST', url: '/api/v1/video/collections/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2' }) },
  { name: 'video collection delete again', method: 'POST', url: '/api/v1/video/collections/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vcol2' }) },
  { name: 'video collections final empty', method: 'GET', url: '/api/v1/video/collections', headers: { authorization: A } },

  // ---- video 域第二片（P3-T3b：进度 / 已观看 / 收藏 / 系列收藏 / 统计 10 路由）
  { name: 'video stats default', method: 'GET', url: '/api/v1/video/stats', headers: { authorization: A } },
  { name: 'video stats tv library', method: 'GET', url: '/api/v1/video/stats?libraryId=vlib_tv', headers: { authorization: A } },
  { name: 'video stats offline smb library', method: 'GET', url: '/api/v1/video/stats?libraryId=vlib_smb_off', headers: { authorization: A } },
  { name: 'video stats missing library', method: 'GET', url: '/api/v1/video/stats?libraryId=nope', headers: { authorization: A } },
  { name: 'video progress missing item', method: 'GET', url: '/api/v1/video/progress?id=nope', headers: { authorization: A } },
  { name: 'video progress vm3 initial', method: 'GET', url: '/api/v1/video/progress?id=vm3', headers: { authorization: A } },
  { name: 'video progress save vm3', method: 'POST', url: '/api/v1/video/progress/save', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vm3', position: '120s', percent: 12 }), normKeys: ['updatedAt'] },
  { name: 'video progress get vm3 saved', method: 'GET', url: '/api/v1/video/progress?id=vm3', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress save vm3 older client ignored', method: 'POST', url: '/api/v1/video/progress/save', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vm3', position: '50s', percent: 50, updatedAt: 1 }), normKeys: ['updatedAt'] },
  { name: 'video progress save vm3 future client overwrites', method: 'POST', url: '/api/v1/video/progress/save', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vm3', position: '950s', percent: 95, updatedAt: 9999999999999 }), normKeys: ['updatedAt'] },
  { name: 'video progress save unknown item', method: 'POST', url: '/api/v1/video/progress/save', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', percent: 10 }) },
  { name: 'video progress save missing percent schema', method: 'POST', url: '/api/v1/video/progress/save', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vm3' }) },
  { name: 'video progress list all', method: 'GET', url: '/api/v1/video/progress/list', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list finished', method: 'GET', url: '/api/v1/video/progress/list?state=finished', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list unfinished', method: 'GET', url: '/api/v1/video/progress/list?state=unfinished', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list by series', method: 'GET', url: '/api/v1/video/progress/list?series=The.Last.of.Us', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list by library', method: 'GET', url: '/api/v1/video/progress/list?libraryId=vlib_tv', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list limit1', method: 'GET', url: '/api/v1/video/progress/list?limit=1', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'video progress list bad state schema', method: 'GET', url: '/api/v1/video/progress/list?state=bogus', headers: { authorization: A } },
  { name: 'video progress clear series', method: 'POST', url: '/api/v1/video/progress/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us' }) },
  { name: 'video progress list series cleared', method: 'GET', url: '/api/v1/video/progress/list?series=The.Last.of.Us', headers: { authorization: A } },
  { name: 'video progress clear finished', method: 'POST', url: '/api/v1/video/progress/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ onlyFinished: true }) },
  { name: 'video progress list finished cleared', method: 'GET', url: '/api/v1/video/progress/list?state=finished', headers: { authorization: A } },
  { name: 'video progress clear all', method: 'POST', url: '/api/v1/video/progress/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'video progress clear all again', method: 'POST', url: '/api/v1/video/progress/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'video progress list final empty', method: 'GET', url: '/api/v1/video/progress/list', headers: { authorization: A } },
  { name: 'video watch empty ids schema', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [], watched: true }) },
  { name: 'video watch whitespace ids', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['  '], watched: true }) },
  { name: 'video watch missing watched schema', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2'] }) },
  { name: 'video watch mark vm2', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2'], watched: true }) },
  { name: 'video watch mark duplicate ids', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2', 'vm2'], watched: true }) },
  { name: 'video watch mark series expand', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv3'], watched: true, expandSeries: true }) },
  { name: 'video watch unmark series expand', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv1'], watched: false, expandSeries: true }) },
  { name: 'video search vm2 watched after watch', method: 'GET', url: '/api/v1/video/search?q=Interstellar', headers: { authorization: A } },
  { name: 'video watch unmark vm2', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2'], watched: false }) },
  { name: 'video search vm2 unwatched after unmark', method: 'GET', url: '/api/v1/video/search?q=Interstellar', headers: { authorization: A } },
  { name: 'video favorites set empty schema', method: 'POST', url: '/api/v1/video/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [], favorite: true }) },
  { name: 'video favorites set true', method: 'POST', url: '/api/v1/video/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2', 'vtv1', 'nope'], favorite: true }) },
  { name: 'video favorites list all', method: 'GET', url: '/api/v1/video/favorites', headers: { authorization: A } },
  { name: 'video favorites list tv library', method: 'GET', url: '/api/v1/video/favorites?libraryId=vlib_tv', headers: { authorization: A } },
  { name: 'video favorites list movie library', method: 'GET', url: '/api/v1/video/favorites?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video favorites list limit1', method: 'GET', url: '/api/v1/video/favorites?limit=1', headers: { authorization: A } },
  { name: 'video favorites set false', method: 'POST', url: '/api/v1/video/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vm2', 'nope'], favorite: false }) },
  { name: 'video favorites list after remove vm2', method: 'GET', url: '/api/v1/video/favorites', headers: { authorization: A } },
  { name: 'video favorites set false all', method: 'POST', url: '/api/v1/video/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv1'], favorite: false }) },
  { name: 'video favorites list final empty', method: 'GET', url: '/api/v1/video/favorites', headers: { authorization: A } },
  { name: 'video series favorites initial empty', method: 'GET', url: '/api/v1/video/series/favorites', headers: { authorization: A } },
  { name: 'video series favorites set whitespace series', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: '  ', favorite: true }) },
  { name: 'video series favorites set missing series data', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'No.Such', favorite: true }) },
  { name: 'video series favorites set true', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us', libraryId: 'vlib_tv', favorite: true }) },
  { name: 'video series favorites set true again', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us', libraryId: 'vlib_tv', favorite: true }) },
  { name: 'video series favorites list one', method: 'GET', url: '/api/v1/video/series/favorites', headers: { authorization: A }, normKeys: ['createdAt'] },
  { name: 'video series favorites set true no lib', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us', favorite: true }) },
  { name: 'video series favorites unset false', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us', libraryId: 'vlib_tv', favorite: false }) },
  { name: 'video series favorites list empty', method: 'GET', url: '/api/v1/video/series/favorites', headers: { authorization: A } },
  { name: 'video series favorites set missing favorite schema', method: 'POST', url: '/api/v1/video/series/favorites/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ series: 'The.Last.of.Us' }) },

  // ---- video 域第三片（P3-T3c：影片详情 / 剧集选集 / 剧集列表 3 路由）
  { name: 'video item vm1', method: 'GET', url: '/api/v1/video/item?id=vm1', headers: { authorization: A }, before: videoSeriesFixtures },
  { name: 'video item vm2 unscraped', method: 'GET', url: '/api/v1/video/item?id=vm2', headers: { authorization: A } },
  { name: 'video item image fallback', method: 'GET', url: '/api/v1/video/item?id=vimg1', headers: { authorization: A } },
  { name: 'video item missing', method: 'GET', url: '/api/v1/video/item?id=nope', headers: { authorization: A } },
  { name: 'video item whitespace id', method: 'GET', url: '/api/v1/video/item?id=%20', headers: { authorization: A } },
  { name: 'video item empty id schema', method: 'GET', url: '/api/v1/video/item?id=', headers: { authorization: A } },
  { name: 'video item missing id schema', method: 'GET', url: '/api/v1/video/item', headers: { authorization: A } },
  { name: 'video series items last three', method: 'GET', url: '/api/v1/video/series/items?name=The.Last.of.Us', headers: { authorization: A } },
  { name: 'video series items gap missing', method: 'GET', url: '/api/v1/video/series/items?name=Gap.Show', headers: { authorization: A } },
  { name: 'video series items gap limit2', method: 'GET', url: '/api/v1/video/series/items?name=Gap.Show&limit=2', headers: { authorization: A } },
  { name: 'video series items wrong lib', method: 'GET', url: '/api/v1/video/series/items?name=Gap.Show&libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video series items missing series', method: 'GET', url: '/api/v1/video/series/items?name=No.Such', headers: { authorization: A } },
  { name: 'video series items whitespace name', method: 'GET', url: '/api/v1/video/series/items?name=%20%20', headers: { authorization: A } },
  { name: 'video series items missing name schema', method: 'GET', url: '/api/v1/video/series/items', headers: { authorization: A } },
  { name: 'video series items limit0 schema', method: 'GET', url: '/api/v1/video/series/items?name=Gap.Show&limit=0', headers: { authorization: A } },
  { name: 'video watch series two eps for list', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv1', 'vtv2'], watched: true }) },
  { name: 'video series list default name asc', method: 'GET', url: '/api/v1/video/series', headers: { authorization: A } },
  { name: 'video series list updated desc', method: 'GET', url: '/api/v1/video/series?sortBy=updated', headers: { authorization: A } },
  { name: 'video series list episodes desc', method: 'GET', url: '/api/v1/video/series?sortBy=episodes', headers: { authorization: A } },
  { name: 'video series list seasons desc', method: 'GET', url: '/api/v1/video/series?sortBy=seasons', headers: { authorization: A } },
  { name: 'video series list updated asc', method: 'GET', url: '/api/v1/video/series?sortBy=updated&sortOrder=asc', headers: { authorization: A } },
  { name: 'video series list name desc', method: 'GET', url: '/api/v1/video/series?sortBy=name&sortOrder=desc', headers: { authorization: A } },
  { name: 'video series list unwatched', method: 'GET', url: '/api/v1/video/series?watched=unwatched', headers: { authorization: A } },
  { name: 'video series list watching', method: 'GET', url: '/api/v1/video/series?watched=watching', headers: { authorization: A } },
  { name: 'video series list watched none yet', method: 'GET', url: '/api/v1/video/series?watched=watched', headers: { authorization: A } },
  { name: 'video watch series third ep for list', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv3'], watched: true }) },
  { name: 'video series list watched all', method: 'GET', url: '/api/v1/video/series?watched=watched', headers: { authorization: A } },
  { name: 'video series list watching after all', method: 'GET', url: '/api/v1/video/series?watched=watching', headers: { authorization: A } },
  { name: 'video watch series unmark all for list', method: 'POST', url: '/api/v1/video/watch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vtv1', 'vtv2', 'vtv3'], watched: false }) },
  { name: 'video series list unwatched again', method: 'GET', url: '/api/v1/video/series?watched=unwatched', headers: { authorization: A } },
  { name: 'video series list search gap', method: 'GET', url: '/api/v1/video/series?q=gap', headers: { authorization: A } },
  { name: 'video series list search pinyin', method: 'GET', url: '/api/v1/video/series?q=zui', headers: { authorization: A } },
  { name: 'video series list search upper', method: 'GET', url: '/api/v1/video/series?q=ALPHA', headers: { authorization: A } },
  { name: 'video series list tv lib', method: 'GET', url: '/api/v1/video/series?libraryId=vlib_tv', headers: { authorization: A } },
  { name: 'video series list movie lib empty', method: 'GET', url: '/api/v1/video/series?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video series list invalid watched passthrough', method: 'GET', url: '/api/v1/video/series?watched=bogus', headers: { authorization: A } },
  { name: 'video series list cursor page1', method: 'GET', url: '/api/v1/video/series?limit=1', headers: { authorization: A }, capture: { seriesCur1: 'nextCursor' } },
  { name: 'video series list cursor page2', method: 'GET', url: '/api/v1/video/series?limit=1&cursor={{cap:seriesCur1}}', headers: { authorization: A }, capture: { seriesCur2: 'nextCursor' } },
  { name: 'video series list cursor page3', method: 'GET', url: '/api/v1/video/series?limit=1&cursor={{cap:seriesCur2}}', headers: { authorization: A } },
  { name: 'video series list episodes cursor page1', method: 'GET', url: '/api/v1/video/series?limit=1&sortBy=episodes', headers: { authorization: A }, capture: { seriesEpCur1: 'nextCursor' } },
  { name: 'video series list episodes cursor page2', method: 'GET', url: '/api/v1/video/series?limit=1&sortBy=episodes&cursor={{cap:seriesEpCur1}}', headers: { authorization: A }, capture: { seriesEpCur2: 'nextCursor' } },
  { name: 'video series list episodes cursor page3', method: 'GET', url: '/api/v1/video/series?limit=1&sortBy=episodes&cursor={{cap:seriesEpCur2}}', headers: { authorization: A } },
  { name: 'video series list updated cursor page1', method: 'GET', url: '/api/v1/video/series?limit=2&sortBy=updated', headers: { authorization: A }, capture: { seriesUpdCur1: 'nextCursor' } },
  { name: 'video series list updated cursor page2', method: 'GET', url: '/api/v1/video/series?limit=2&sortBy=updated&cursor={{cap:seriesUpdCur1}}', headers: { authorization: A } },
  { name: 'video series list invalid cursor', method: 'GET', url: '/api/v1/video/series?cursor=not-base64!!', headers: { authorization: A } },
  { name: 'video series list empty cursor', method: 'GET', url: '/api/v1/video/series?cursor=', headers: { authorization: A } },
  { name: 'video series list limit0 schema', method: 'GET', url: '/api/v1/video/series?limit=0', headers: { authorization: A } },

  // ---- video 域第四片（P3-T3d：列表 / 计数 2 路由）
  { name: 'video list movie default', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie', headers: { authorization: A }, before: videoListFixtures },
  { name: 'video list movie limit2 page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&limit=2', headers: { authorization: A }, capture: { listCur1: 'nextCursor' } },
  { name: 'video list movie limit2 page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&limit=2&cursor={{cap:listCur1}}', headers: { authorization: A } },
  { name: 'video list movie empty cursor', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&cursor=', headers: { authorization: A } },
  { name: 'video list movie name asc explicit', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=name&sortOrder=asc', headers: { authorization: A } },
  { name: 'video list movie name desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=name&sortOrder=desc', headers: { authorization: A } },
  { name: 'video list movie createTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=createTime', headers: { authorization: A } },
  { name: 'video list movie createTime asc page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=createTime&sortOrder=asc&limit=1', headers: { authorization: A }, capture: { listCreateCur1: 'nextCursor' } },
  { name: 'video list movie createTime asc page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=createTime&sortOrder=asc&limit=1&cursor={{cap:listCreateCur1}}', headers: { authorization: A }, capture: { listCreateCur2: 'nextCursor' } },
  { name: 'video list movie createTime asc page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=createTime&sortOrder=asc&limit=1&cursor={{cap:listCreateCur2}}', headers: { authorization: A } },
  { name: 'video list movie year desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=year', headers: { authorization: A } },
  { name: 'video list movie score desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=score', headers: { authorization: A } },
  { name: 'video list movie duration desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=duration', headers: { authorization: A } },
  { name: 'video list movie viewTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=viewTime', headers: { authorization: A } },
  { name: 'video list movie viewTime asc page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=viewTime&sortOrder=asc&limit=1', headers: { authorization: A }, capture: { listViewCur1: 'nextCursor' } },
  { name: 'video list movie viewTime asc page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=viewTime&sortOrder=asc&limit=1&cursor={{cap:listViewCur1}}', headers: { authorization: A }, capture: { listViewCur2: 'nextCursor' } },
  { name: 'video list movie viewTime asc page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=viewTime&sortOrder=asc&limit=1&cursor={{cap:listViewCur2}}', headers: { authorization: A } },
  { name: 'video list movie takenTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=takenTime', headers: { authorization: A } },
  { name: 'video list movie takenTime asc page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=takenTime&sortOrder=asc&limit=1', headers: { authorization: A }, capture: { listTakenCur1: 'nextCursor' } },
  { name: 'video list movie takenTime asc page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=takenTime&sortOrder=asc&limit=1&cursor={{cap:listTakenCur1}}', headers: { authorization: A } },
  { name: 'video list movie sortBy bogus fallback', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortBy=bogus', headers: { authorization: A } },
  { name: 'video list movie sortOrder bogus fallback', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sortOrder=sideways', headers: { authorization: A } },
  { name: 'video list movie years 2024', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&years=2024', headers: { authorization: A } },
  { name: 'video list movie years empty and 2024', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&years=0,2024', headers: { authorization: A } },
  { name: 'video list movie years invalid ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&years=abcd,12345', headers: { authorization: A } },
  { name: 'video list movie genres sci-fi', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&genres=%E7%A7%91%E5%B9%BB', headers: { authorization: A } },
  { name: 'video list movie regions us', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&regions=%E7%BE%8E%E5%9B%BD', headers: { authorization: A } },
  { name: 'video list movie actor dirty name', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&actor=%E6%8F%90%E8%8E%AB%E8%A5%BF%C2%B7%E6%9F%A5%E6%8B%89%E6%A2%85', headers: { authorization: A } },
  { name: 'video list movie director', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&director=%E8%AF%BA%E5%85%B0', headers: { authorization: A } },
  { name: 'video list movie watched true', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&watched=true', headers: { authorization: A } },
  { name: 'video list movie watched false', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&watched=false', headers: { authorization: A } },
  { name: 'video list movie watched bogus ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&watched=bogus', headers: { authorization: A } },
  { name: 'video list movie scraped true', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&scraped=true', headers: { authorization: A } },
  { name: 'video list movie scraped false', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&scraped=false', headers: { authorization: A } },
  { name: 'video list movie flag 4k', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&flag=4k', headers: { authorization: A } },
  { name: 'video list movie flag hdr', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&flag=hdr', headers: { authorization: A } },
  { name: 'video list movie flag atmos', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&flag=atmos', headers: { authorization: A } },
  { name: 'video list movie flag long', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&flag=long', headers: { authorization: A } },
  { name: 'video list movie resolution 1080', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&resolution=1080', headers: { authorization: A } },
  { name: 'video list jp resolution 4k', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_jp&resolution=4k', headers: { authorization: A } },
  { name: 'video list jp tag uncensored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_jp&jpTag=uncensored', headers: { authorization: A } },
  { name: 'video list jp tag ltx', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_jp&jpTag=ltx', headers: { authorization: A } },
  { name: 'video list jp tag cracked', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_jp&jpTag=cracked', headers: { authorization: A } },
  { name: 'video list movie combined filters', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&genres=%E7%A7%91%E5%B9%BB&years=2024&flag=4k&watched=true&scraped=true&sortBy=score&sortOrder=desc&limit=5', headers: { authorization: A } },
  { name: 'video list movie source movies2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sourceId=vsrc_movie2', headers: { authorization: A } },
  { name: 'video list movie source movies root', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sourceId=vsrc_movie1', headers: { authorization: A } },
  { name: 'video list movie source unknown empty', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sourceId=nope', headers: { authorization: A } },
  { name: 'video list movie source cross lib empty', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&sourceId=vsrc_jp', headers: { authorization: A } },
  { name: 'video list tv series gap', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&series=Gap.Show', headers: { authorization: A } },
  { name: 'video list tv series none', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&series=none', headers: { authorization: A } },
  { name: 'video list tv series whitespace ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&series=%20%20', headers: { authorization: A } },
  { name: 'video list tv series last of us', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&series=The.Last.of.Us', headers: { authorization: A } },
  { name: 'video list movie series none', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&series=none', headers: { authorization: A } },
  { name: 'video list movie series trimmed', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&series=%20The.Last.of.Us%20', headers: { authorization: A } },
  { name: 'video list tv q gap fts', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&q=Gap', headers: { authorization: A } },
  { name: 'video list tv q pinyin zui', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_tv&q=zui', headers: { authorization: A } },
  { name: 'video list movie q chinese two chars', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=%E6%B2%99%E4%B8%98', headers: { authorization: A } },
  { name: 'video list movie q fts interstellar', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=Interstellar', headers: { authorization: A } },
  { name: 'video list movie q pinyin shaqiu2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=shaqiu2', headers: { authorization: A } },
  { name: 'video list movie q pinyin liu', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=liu', headers: { authorization: A } },
  { name: 'video list movie q no match', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=zzznomatch', headers: { authorization: A } },
  { name: 'video list movie q blank ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&q=%20%20', headers: { authorization: A } },
  { name: 'video list movie folder dotdot invalid', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&folderPath=movies%2F..%2Fx', headers: { authorization: A } },
  { name: 'video list movie folder outside forbidden', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&folderPath=other%2Fx', headers: { authorization: A } },
  { name: 'video list movie folder valid ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&folderPath=movies&folderMode=exact', headers: { authorization: A } },
  { name: 'video list movie folder slash normalized', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&folderPath=%2Fmovies%2F&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list no library all', method: 'GET', url: '/api/v1/video/list', headers: { authorization: A } },
  { name: 'video list no library limit2 page1', method: 'GET', url: '/api/v1/video/list?limit=2', headers: { authorization: A }, capture: { listAllCur1: 'nextCursor' } },
  { name: 'video list no library limit2 page2', method: 'GET', url: '/api/v1/video/list?limit=2&cursor={{cap:listAllCur1}}', headers: { authorization: A } },
  { name: 'video list cursor invalid', method: 'GET', url: '/api/v1/video/list?cursor=not-base64%21%21', headers: { authorization: A } },
  { name: 'video list cursor old title rejected', method: 'GET', url: '/api/v1/video/list?cursor=eyJ0IjoieCIsImkiOiJ2bTEifQ', headers: { authorization: A } },
  { name: 'video list cursor old time rejected', method: 'GET', url: '/api/v1/video/list?cursor=MTcwMDAwMDAwMHx2bTE', headers: { authorization: A } },
  { name: 'video list prune missing file lib', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_prune', headers: { authorization: A } },
  { name: 'video item pruned missing file gone', method: 'GET', url: '/api/v1/video/item?id=vprune1', headers: { authorization: A } },
  { name: 'video list count prune lib after prune', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_prune', headers: { authorization: A } },
  { name: 'video list prune missing folder', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_prunefolder&folderPath=pf%2Fgone&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list count prune folder after prune', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_prunefolder', headers: { authorization: A } },
  { name: 'video list images movie lib', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image', headers: { authorization: A } },
  { name: 'video list images limit1 page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&limit=1', headers: { authorization: A }, capture: { imgCur1: 'nextCursor' } },
  { name: 'video list images limit1 page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&limit=1&cursor={{cap:imgCur1}}', headers: { authorization: A }, capture: { imgCur2: 'nextCursor' } },
  { name: 'video list images limit1 page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&limit=1&cursor={{cap:imgCur2}}', headers: { authorization: A } },
  { name: 'video list images createTime desc page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=createTime&limit=1', headers: { authorization: A }, capture: { imgCreateCur1: 'nextCursor' } },
  { name: 'video list images createTime desc page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=createTime&limit=1&cursor={{cap:imgCreateCur1}}', headers: { authorization: A }, capture: { imgCreateCur2: 'nextCursor' } },
  { name: 'video list images createTime desc page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=createTime&limit=1&cursor={{cap:imgCreateCur2}}', headers: { authorization: A } },
  { name: 'video list images createTime asc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=createTime&sortOrder=asc', headers: { authorization: A } },
  { name: 'video list images takenTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=takenTime', headers: { authorization: A } },
  { name: 'video list images viewTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=viewTime', headers: { authorization: A } },
  { name: 'video list images sortBy bogus fallback', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortBy=bogus', headers: { authorization: A } },
  { name: 'video list images sortOrder bogus fallback', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&sortOrder=sideways', headers: { authorization: A } },
  { name: 'video list images letter c', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&letter=c', headers: { authorization: A } },
  { name: 'video list images letter d', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&letter=d', headers: { authorization: A } },
  { name: 'video list images letter hash', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&letter=%23', headers: { authorization: A } },
  { name: 'video list images letter z', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&letter=z', headers: { authorization: A } },
  { name: 'video list images folder movies exact', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&folderPath=movies&folderMode=exact', headers: { authorization: A } },
  { name: 'video list images folder movies subtree', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&folderPath=movies&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list images folder movies2 exact empty', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&folderPath=movies2&folderMode=exact', headers: { authorization: A } },
  { name: 'video list images folder other forbidden', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&folderPath=other&folderMode=exact', headers: { authorization: A } },
  { name: 'video list images folder dotdot invalid', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_movie&mediaType=image&folderPath=..', headers: { authorization: A } },
  { name: 'video list images missing library empty', method: 'GET', url: '/api/v1/video/list?libraryId=nope&mediaType=image', headers: { authorization: A } },
  { name: 'video list images no library all', method: 'GET', url: '/api/v1/video/list?mediaType=image', headers: { authorization: A } },
  { name: 'video list mixed default name asc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed', headers: { authorization: A } },
  { name: 'video list mixed default cache repeat', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed', headers: { authorization: A } },
  { name: 'video list mixed name limit1 page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&limit=1', headers: { authorization: A }, capture: { mixCur1: 'nextCursor' } },
  { name: 'video list mixed name limit1 page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&limit=1&cursor={{cap:mixCur1}}', headers: { authorization: A }, capture: { mixCur2: 'nextCursor' } },
  { name: 'video list mixed name limit1 page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&limit=1&cursor={{cap:mixCur2}}', headers: { authorization: A } },
  { name: 'video list mixed createTime desc page1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=createTime&limit=1', headers: { authorization: A }, capture: { mixCreateCur1: 'nextCursor' } },
  { name: 'video list mixed createTime desc page2', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=createTime&limit=1&cursor={{cap:mixCreateCur1}}', headers: { authorization: A }, capture: { mixCreateCur2: 'nextCursor' } },
  { name: 'video list mixed createTime desc page3', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=createTime&limit=1&cursor={{cap:mixCreateCur2}}', headers: { authorization: A } },
  { name: 'video list mixed createTime asc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=createTime&sortOrder=asc', headers: { authorization: A } },
  { name: 'video list mixed takenTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=takenTime', headers: { authorization: A } },
  { name: 'video list mixed viewTime desc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=viewTime', headers: { authorization: A } },
  { name: 'video list mixed viewTime asc', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sortBy=viewTime&sortOrder=asc', headers: { authorization: A } },
  { name: 'video list mixed letter b', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&letter=b', headers: { authorization: A } },
  { name: 'video list mixed mediaType video', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&mediaType=video', headers: { authorization: A } },
  { name: 'video list mixed mediaType image', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&mediaType=image', headers: { authorization: A } },
  { name: 'video list mixed mediaType video limit1', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&mediaType=video&limit=1', headers: { authorization: A } },
  { name: 'video list mixed folder exact root', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix&folderMode=exact', headers: { authorization: A } },
  { name: 'video list mixed folder subtree root', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list mixed folder exact sub', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix%2Fsub&folderMode=exact', headers: { authorization: A } },
  { name: 'video list mixed folder subtree sub', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix%2Fsub&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list mixed folder outside forbidden', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=other&folderMode=exact', headers: { authorization: A } },
  { name: 'video list mixed folder dotdot invalid', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix%2F..%2Fx', headers: { authorization: A } },
  { name: 'video list mixed folder bogus mode', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix%2Fsub&folderMode=bogus', headers: { authorization: A } },
  { name: 'video list mixed series gap', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&series=Gap.Show', headers: { authorization: A } },
  { name: 'video list mixed series none', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&series=none', headers: { authorization: A } },
  { name: 'video list mixed source ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&sourceId=nope', headers: { authorization: A } },
  { name: 'video list mixed cursor invalid', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&cursor=not-base64%21%21', headers: { authorization: A } },
  { name: 'video list mixed old title cursor ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&cursor=eyJ0IjoieCIsImkiOiJ2bTEifQ', headers: { authorization: A } },
  { name: 'video list mixed old time cursor ignored', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&cursor=MTcwMDAwMDAwMHx2bTE', headers: { authorization: A } },
  { name: 'video list mixed folder deleted empty', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&folderPath=mix%2Fdeleted&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list count default all', method: 'GET', url: '/api/v1/video/list/count', headers: { authorization: A } },
  { name: 'video list count movie lib', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video list count jp lib', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_jp', headers: { authorization: A } },
  { name: 'video list count tv lib', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv', headers: { authorization: A } },
  { name: 'video list count tv gap series', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&series=Gap.Show', headers: { authorization: A } },
  { name: 'video list count tv series none', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&series=none', headers: { authorization: A } },
  { name: 'video list count tv series whitespace', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&series=%20%20', headers: { authorization: A } },
  { name: 'video list count tv q gap fts', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&q=gap', headers: { authorization: A } },
  { name: 'video list count tv q pinyin zui', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&q=zui', headers: { authorization: A } },
  { name: 'video list count tv q chinese ep1', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_tv&q=%E7%AC%AC1%E9%9B%86', headers: { authorization: A } },
  { name: 'video list count mixed default', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed', headers: { authorization: A } },
  { name: 'video list count mixed mediaType image', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&mediaType=image', headers: { authorization: A } },
  { name: 'video list count mixed mediaType video', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&mediaType=video', headers: { authorization: A } },
  { name: 'video list count mixed q banana', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&q=banana', headers: { authorization: A } },
  { name: 'video list count mixed q pingguo', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&q=pingguo', headers: { authorization: A } },
  { name: 'video list count mixed letter b', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&letter=b', headers: { authorization: A } },
  { name: 'video list count mixed letter hash', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&letter=%23', headers: { authorization: A } },
  { name: 'video list count mixed folder exact root', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix&folderMode=exact', headers: { authorization: A } },
  { name: 'video list count mixed folder subtree root', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list count mixed folder exact sub', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix%2Fsub&folderMode=exact', headers: { authorization: A } },
  { name: 'video list count mixed folder subtree sub', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix%2Fsub&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list count mixed folder deleted', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix%2Fdeleted&folderMode=subtree', headers: { authorization: A } },
  { name: 'video list count mixed folder outside zero', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=other&folderMode=exact', headers: { authorization: A } },
  { name: 'video list count mixed folder dotdot zero', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_mixed&folderPath=mix%2F..%2Fx', headers: { authorization: A } },
  { name: 'video list count movie mediaType image zero', method: 'GET', url: '/api/v1/video/list/count?libraryId=vlib_movie&mediaType=image', headers: { authorization: A } },
  { name: 'video list count no lib mediaType video all', method: 'GET', url: '/api/v1/video/list/count?mediaType=video', headers: { authorization: A } },
  { name: 'video list count no lib mediaType image zero', method: 'GET', url: '/api/v1/video/list/count?mediaType=image', headers: { authorization: A } },
  { name: 'video list count letter too long schema', method: 'GET', url: '/api/v1/video/list?libraryId=vlib_mixed&letter=ABC', headers: { authorization: A } },

  // ---- video 域第五片（P3-T3e：首页 / 剧集展示信息 2 路由）
  { name: 'video home default', method: 'GET', url: '/api/v1/video/home', headers: { authorization: A }, before: videoHomeFixtures },
  { name: 'video home default repeat', method: 'GET', url: '/api/v1/video/home', headers: { authorization: A } },
  { name: 'video home limits small', method: 'GET', url: '/api/v1/video/home?recommendLimit=2&recentPlayLimit=1&recentAddLimit=1', headers: { authorization: A } },
  { name: 'video home limits max', method: 'GET', url: '/api/v1/video/home?recommendLimit=30&recentPlayLimit=50&recentAddLimit=50', headers: { authorization: A } },
  { name: 'video home invalid recommendLimit 0 schema', method: 'GET', url: '/api/v1/video/home?recommendLimit=0', headers: { authorization: A } },
  { name: 'video home invalid recentAddLimit 51 schema', method: 'GET', url: '/api/v1/video/home?recentAddLimit=51', headers: { authorization: A } },
  { name: 'video series display', method: 'GET', url: '/api/v1/video/series/display', headers: { authorization: A } },
  { name: 'video series display cached repeat', method: 'GET', url: '/api/v1/video/series/display', headers: { authorization: A } },

  // ---- video 域第六片（P3-T3f：设置读写 / 库列表 / 库级开关 4 路由）
  { name: 'video libraries list initial', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },
  { name: 'video settings get default', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put subtitle full', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ subtitle: { preExtract: true, defaultLang: '  ', javUser: '  myuser ', javPass: '  pass  ', assrtToken: ' tok ', openSubtitlesKey: ' key ', xunlei: false, dailyEnable: false, dailyHour: 23 } }) },
  { name: 'video settings get after subtitle', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put subtitle keep pass', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ subtitle: { defaultLang: 'en-US', javUser: '', javPass: '', dailyHour: 0, xunlei: true } }) },
  { name: 'video settings get after subtitle2', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put transcode nvenc bad dir', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ transcode: { hwaccel: 'nvenc', tempDir: ' C:/no/such/dir ' } }) },
  { name: 'video settings get after transcode', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put transcode bogus hwaccel', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ transcode: { hwaccel: 'bogus', tempDir: '' } }) },
  { name: 'video settings get after transcode2', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put trickplay off', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ trickplay: { enabled: false, hwaccel: false } }) },
  { name: 'video settings get after trickplay', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put trickplay hwaccel only', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ trickplay: { hwaccel: true } }) },
  { name: 'video settings get after trickplay2', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A } },
  { name: 'video settings put invalid dailyHour schema', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ subtitle: { dailyHour: 24 } }) },
  { name: 'video settings put invalid tempDir type schema', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ transcode: { tempDir: 123 } }) },
  { name: 'video library flags update movie', method: 'POST', url: '/api/v1/video/libraries/flags', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_movie', showInHome: false, sortOrder: 5, audioNormalize: true, scrapeEnabled: false, autoScrape: true, autoSubtitle: false }) },
  { name: 'video libraries list after flags', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },
  { name: 'video library flags update mixed sort only', method: 'POST', url: '/api/v1/video/libraries/flags', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_mixed', sortOrder: 1 }) },
  { name: 'video library flags missing lib', method: 'POST', url: '/api/v1/video/libraries/flags', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', showInHome: true }) },
  { name: 'video library flags missing id schema', method: 'POST', url: '/api/v1/video/libraries/flags', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ showInHome: true }) },
  { name: 'video library flags sortOrder negative schema', method: 'POST', url: '/api/v1/video/libraries/flags', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_mixed', sortOrder: -1 }) },
  { name: 'video libraries list final', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },

  // ---- video 域第七片（P3-T3g：图片文件夹 / 浏览 3 路由）
  { name: 'video image folders mixed root', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed', headers: { authorization: A } },
  { name: 'video image folders mixed at mix', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix', headers: { authorization: A } },
  { name: 'video image folders mixed at sub', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix%2Fsub', headers: { authorization: A } },
  { name: 'video image folders mixed at sub cached', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix%2Fsub', headers: { authorization: A } },
  { name: 'video image folders mixed deleted dir', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix%2Fdeleted', headers: { authorization: A } },
  { name: 'video image folders mixed outside', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=outside', headers: { authorization: A } },
  { name: 'video image folders mixed dotdot', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix%2F..%2Fx', headers: { authorization: A } },
  { name: 'video image folders missing lib', method: 'GET', url: '/api/v1/video/image/folders?libraryId=nope', headers: { authorization: A } },
  { name: 'video image folders missing libraryId schema', method: 'GET', url: '/api/v1/video/image/folders', headers: { authorization: A } },
  { name: 'video image folders movie lib empty', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video image folders slash normalized', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=%2Fmix%2F', headers: { authorization: A } },
  { name: 'video browse root', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse', headers: { authorization: A }, before: videoBrowseFixtures },
  { name: 'video browse sub1', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&path=sub1', headers: { authorization: A } },
  { name: 'video browse file path', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&path=sub1%2Fextra.txt', headers: { authorization: A } },
  { name: 'video browse dotdot invalid', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&path=..%2Fx', headers: { authorization: A } },
  { name: 'video browse dot segment invalid', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&path=sub1%2F..', headers: { authorization: A } },
  { name: 'video browse source explicit', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&sourceId=vsrc_browse', headers: { authorization: A } },
  { name: 'video browse source missing', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&sourceId=nope', headers: { authorization: A } },
  { name: 'video browse lib missing', method: 'GET', url: '/api/v1/video/browse?libraryId=nope', headers: { authorization: A } },
  { name: 'video browse libraryId missing schema', method: 'GET', url: '/api/v1/video/browse', headers: { authorization: A } },
  { name: 'video browse path missing', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_browse&path=nope', headers: { authorization: A } },
  { name: 'video image folders delete sub', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_mixed', path: 'mix/sub' }), normKeys: ['trashedTo'] },
  { name: 'video image folders mixed root after delete', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed', headers: { authorization: A } },
  { name: 'video image folders deleted sub after delete', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_mixed&folderPath=mix%2Fsub', headers: { authorization: A } },
  { name: 'video image folders delete missing lib', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nope', path: 'mix/sub' }) },
  { name: 'video image folders delete root forbidden', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_mixed', path: 'mix' }) },
  { name: 'video image folders delete outside forbidden', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_mixed', path: 'outside' }) },
  { name: 'video image folders delete dotdot forbidden', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_mixed', path: 'mix/../x' }) },
  { name: 'video image folders delete empty path schema', method: 'POST', url: '/api/v1/video/image/folders/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_mixed', path: '' }) },

  // ---- video 域第八片（P3-T3h：库删除 / 扫描入队 / 刮削进度 4 路由）
  { name: 'video scrape progress default', method: 'GET', url: '/api/v1/video/scrape/progress', headers: { authorization: A }, before: videoOpsFixtures },
  { name: 'video scrape progress days 1', method: 'GET', url: '/api/v1/video/scrape/progress?days=1', headers: { authorization: A } },
  { name: 'video scrape progress days 2', method: 'GET', url: '/api/v1/video/scrape/progress?days=2', headers: { authorization: A } },
  { name: 'video scrape progress days 120', method: 'GET', url: '/api/v1/video/scrape/progress?days=120', headers: { authorization: A } },
  { name: 'video scrape progress days zero schema', method: 'GET', url: '/api/v1/video/scrape/progress?days=0', headers: { authorization: A } },
  { name: 'video scrape progress days 121 schema', method: 'GET', url: '/api/v1/video/scrape/progress?days=121', headers: { authorization: A } },
  { name: 'video scrape progress days abc schema', method: 'GET', url: '/api/v1/video/scrape/progress?days=abc', headers: { authorization: A } },
  { name: 'video libraries remove missing', method: 'POST', url: '/api/v1/video/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'video libraries remove empty id schema', method: 'POST', url: '/api/v1/video/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video libraries remove cascade', method: 'POST', url: '/api/v1/video/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_remove' }) },
  { name: 'video libraries list after remove', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },
  { name: 'video browse removed library 404', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_remove', headers: { authorization: A } },
  { name: 'video item removed 404', method: 'GET', url: '/api/v1/video/item?id=vrm1', headers: { authorization: A } },
  { name: 'video image folders removed library 404', method: 'GET', url: '/api/v1/video/image/folders?libraryId=vlib_remove', headers: { authorization: A } },
  { name: 'video scrape progress refresh enqueue', method: 'POST', url: '/api/v1/video/scrape/progress/refresh', headers: { authorization: A } },
  { name: 'video scan enqueue empty libraryId schema', method: 'POST', url: '/api/v1/video/scan/enqueue', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: '' }) },
  { name: 'video scan enqueue missing library', method: 'POST', url: '/api/v1/video/scan/enqueue', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nope' }) },
  { name: 'video scan enqueue one library', method: 'POST', url: '/api/v1/video/scan/enqueue', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_prune' }) },

  // ---- video 域第九片（P3-T3i：条目删除 / 删除任务 / 浏览删除 3 路由）
  { name: 'video items delete schema empty ids', method: 'POST', url: '/api/v1/video/items/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }), before: videoDeleteFixtures },
  { name: 'video items delete schema missing ids', method: 'POST', url: '/api/v1/video/items/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'video items delete no match', method: 'POST', url: '/api/v1/video/items/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['nope'] }) },
  { name: 'video items delete movie with same stem image', method: 'POST', url: '/api/v1/video/items/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vd1'] }) },
  { name: 'video items delete movie item 404', method: 'GET', url: '/api/v1/video/item?id=vd1', headers: { authorization: A } },
  { name: 'video browse del root after movie trash', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_del', headers: { authorization: A } },
  { name: 'video libraries list after movie trash', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },
  { name: 'video items delete perm permanent', method: 'POST', url: '/api/v1/video/items/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['vd2'], permanent: true }) },
  { name: 'video browse del root after perm permanent', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_del', headers: { authorization: A } },
  { name: 'video items delete task schema empty', method: 'POST', url: '/api/v1/video/items/delete-task', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }) },
  { name: 'video items delete task no match', method: 'POST', url: '/api/v1/video/items/delete-task', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['nope'] }) },
  { name: 'video items delete task two permanent', method: 'POST', url: '/api/v1/video/items/delete-task', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['a', 'b'], permanent: true }) },
  { name: 'video browse delete schema missing path', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel' }) },
  { name: 'video browse delete schema empty path', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: '' }) },
  { name: 'video browse delete missing lib', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nope', path: 'folder1' }) },
  { name: 'video browse delete missing source', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', sourceId: 'nope', path: 'folder1' }) },
  { name: 'video browse delete invalid path', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: '..' }) },
  { name: 'video browse delete source root refused', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: '/' }) },
  { name: 'video browse delete missing path 404', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: 'nope' }) },
  { name: 'video browse delete indexed folder', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: 'folder1' }) },
  { name: 'video browse bdel root after folder delete', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_bdel', headers: { authorization: A } },
  { name: 'video browse delete empty folder', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: 'emptyfolder' }) },
  { name: 'video browse delete unindexed file', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: 'note.txt' }) },
  { name: 'video browse delete unindexed permanent', method: 'POST', url: '/api/v1/video/browse/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_bdel', path: 'perm.txt', permanent: true }) },
  { name: 'video browse bdel root final', method: 'GET', url: '/api/v1/video/browse?libraryId=vlib_bdel', headers: { authorization: A } },

  // ---- video 域第十片（P3-T3j：演员候选 / TMDB 设置读写 3 路由）
  { name: 'video actors default limit 1', method: 'GET', url: '/api/v1/video/actors?limit=1', headers: { authorization: A }, before: videoActorFixtures },
  { name: 'video actors q aya', method: 'GET', url: '/api/v1/video/actors?q=aya', headers: { authorization: A } },
  { name: 'video actors q yamada', method: 'GET', url: '/api/v1/video/actors?q=' + encodeURIComponent('山田'), headers: { authorization: A } },
  { name: 'video actors q hiragana', method: 'GET', url: '/api/v1/video/actors?q=' + encodeURIComponent('あい'), headers: { authorization: A } },
  { name: 'video actors q variant', method: 'GET', url: '/api/v1/video/actors?q=' + encodeURIComponent('髙'), headers: { authorization: A } },
  { name: 'video actors q no match', method: 'GET', url: '/api/v1/video/actors?q=zzz', headers: { authorization: A } },
  { name: 'video actors q aya limit 1', method: 'GET', url: '/api/v1/video/actors?q=aya&limit=1', headers: { authorization: A } },
  { name: 'video actors limit zero schema', method: 'GET', url: '/api/v1/video/actors?limit=0', headers: { authorization: A } },
  { name: 'video actors limit 201 schema', method: 'GET', url: '/api/v1/video/actors?limit=201', headers: { authorization: A } },
  { name: 'video actors q too long schema', method: 'GET', url: '/api/v1/video/actors?q=' + 'a'.repeat(81), headers: { authorization: A } },
  { name: 'video tmdb settings get default', method: 'GET', url: '/api/v1/video/tmdb/settings', headers: { authorization: A } },
  { name: 'video tmdb settings set full', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: '  key-456  ', language: '  en-US  ', writeSidecar: true, minScore: 3.5 }) },
  { name: 'video tmdb settings get after full', method: 'GET', url: '/api/v1/video/tmdb/settings', headers: { authorization: A } },
  { name: 'video tmdb settings set reset', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: '', language: '   ', writeSidecar: false, minScore: 0 }) },
  { name: 'video tmdb settings get after reset', method: 'GET', url: '/api/v1/video/tmdb/settings', headers: { authorization: A } },
  { name: 'video tmdb settings set partial', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ language: ' ja-JP ', minScore: 4 }) },
  { name: 'video tmdb settings get after partial', method: 'GET', url: '/api/v1/video/tmdb/settings', headers: { authorization: A } },
  { name: 'video tmdb settings minScore 21 schema', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ minScore: 21 }) },
  { name: 'video tmdb settings minScore negative schema', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ minScore: -1 }) },
  { name: 'video tmdb settings apiKey too long schema', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'k'.repeat(201) }) },
  { name: 'video tmdb settings language too long schema', method: 'POST', url: '/api/v1/video/tmdb/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ language: 'x'.repeat(17) }) },

  // ---- video 域第十一片（P3-T3k：演员收藏/屏蔽/封面/收藏列表与榜单清理 5 路由）
  { name: 'video jp actor favorites initial', method: 'GET', url: '/api/v1/video/jp_actor/favorites', headers: { authorization: A }, before: videoJpActorFixtures },
  { name: 'video jp actor favorite add new', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子', favorite: true }) },
  { name: 'video jp actor favorites after add', method: 'GET', url: '/api/v1/video/jp_actor/favorites', headers: { authorization: A } },
  { name: 'video jp actor favorite duplicate', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'Aya Ueto', favorite: true }) },
  { name: 'video jp actor favorites after duplicate', method: 'GET', url: '/api/v1/video/jp_actor/favorites', headers: { authorization: A } },
  { name: 'video jp actor favorite remove', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'Aya Ueto', favorite: false }) },
  { name: 'video jp actor favorites after remove', method: 'GET', url: '/api/v1/video/jp_actor/favorites', headers: { authorization: A } },
  { name: 'video jp actor favorite remove missing', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'zzz', favorite: false }) },
  { name: 'video jp actor favorite schema empty name', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', favorite: true }) },
  { name: 'video jp actor favorite schema missing flag', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子' }) },
  { name: 'video jp actor favorite schema missing name', method: 'POST', url: '/api/v1/video/jp_actor/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ favorite: true }) },
  { name: 'video jp actor block add new', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子', blocked: true }) },
  { name: 'video jp actor block update existing', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'Aya Ueto', blocked: true }) },
  { name: 'video jp actor block remove', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'Aya Ueto', blocked: false }) },
  { name: 'video jp actor block remove missing', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'zzz', blocked: false }) },
  { name: 'video jp actor block schema empty name', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', blocked: true }) },
  { name: 'video jp actor block schema missing flag', method: 'POST', url: '/api/v1/video/jp_actor/block', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子' }) },
  { name: 'video jp actor cover by link', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: ' 花子 ', itemId: 'vd_keep' }) },
  { name: 'video jp actor cover by nfo fallback', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '三上悠亚', itemId: 'va2' }) },
  { name: 'video jp actor cover not in works', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子', itemId: 'nope' }) },
  { name: 'video jp actor cover nfo mismatch', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '三上悠亚', itemId: 'vd_keep' }) },
  { name: 'video jp actor cover clear', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子', itemId: null }) },
  { name: 'video jp actor cover spaces name', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '   ', itemId: null }) },
  { name: 'video jp actor cover schema empty name', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', itemId: null }) },
  { name: 'video jp actor cover schema missing itemId', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子' }) },
  { name: 'video jp actor cover schema empty itemId', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '花子', itemId: '' }) },
  { name: 'video jp actor cover schema name too long', method: 'POST', url: '/api/v1/video/jp_actor/cover', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x'.repeat(65), itemId: null }) },
  { name: 'video jp rank clear first', method: 'POST', url: '/api/v1/video/jp_rank/clear', headers: { authorization: A } },
  { name: 'video jp rank clear second', method: 'POST', url: '/api/v1/video/jp_rank/clear', headers: { authorization: A } },

  // ---- video 域第十二片（P3-T3l：演员列表/作品/库自动字幕开关 3 路由）
  { name: 'video jp actor list default', method: 'GET', url: '/api/v1/video/jp_actor/list', headers: { authorization: A }, before: videoJpActorListFixtures },
  { name: 'video jp actor list include blocked 1', method: 'GET', url: '/api/v1/video/jp_actor/list?includeBlocked=1', headers: { authorization: A } },
  { name: 'video jp actor list include blocked yes', method: 'GET', url: '/api/v1/video/jp_actor/list?includeBlocked=yes', headers: { authorization: A } },
  { name: 'video jp actor list library movie', method: 'GET', url: '/api/v1/video/jp_actor/list?libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video jp actor list resolution 4k', method: 'GET', url: '/api/v1/video/jp_actor/list?resolution=4k', headers: { authorization: A } },
  { name: 'video jp actor list resolution 1080', method: 'GET', url: '/api/v1/video/jp_actor/list?resolution=1080', headers: { authorization: A } },
  { name: 'video jp actor list jpTag uncensored', method: 'GET', url: '/api/v1/video/jp_actor/list?jpTag=uncensored', headers: { authorization: A } },
  { name: 'video jp actor list genre action', method: 'GET', url: '/api/v1/video/jp_actor/list?genre=' + encodeURIComponent('动作'), headers: { authorization: A } },
  { name: 'video jp actor list genre drama', method: 'GET', url: '/api/v1/video/jp_actor/list?genre=' + encodeURIComponent('剧情'), headers: { authorization: A } },
  { name: 'video jp actor list source del', method: 'GET', url: '/api/v1/video/jp_actor/list?sourceId=vsrc_del', headers: { authorization: A } },
  { name: 'video jp actor list source missing', method: 'GET', url: '/api/v1/video/jp_actor/list?sourceId=nope', headers: { authorization: A } },
  { name: 'video jp actor list library del include blocked', method: 'GET', url: '/api/v1/video/jp_actor/list?libraryId=vlib_del&includeBlocked=1', headers: { authorization: A } },
  { name: 'video jp actor list limit 1', method: 'GET', url: '/api/v1/video/jp_actor/list?limit=1', headers: { authorization: A } },
  { name: 'video jp actor list limit abc default', method: 'GET', url: '/api/v1/video/jp_actor/list?limit=abc', headers: { authorization: A } },
  { name: 'video jp actor works key', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲'), headers: { authorization: A } },
  { name: 'video jp actor works key limit 1', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&limit=1', headers: { authorization: A } },
  { name: 'video jp actor works name', method: 'GET', url: '/api/v1/video/jp_actor/works?name=' + encodeURIComponent('演员乙'), headers: { authorization: A } },
  { name: 'video jp actor works fallback nfo key name', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('无关联甲') + '&name=' + encodeURIComponent('无关联甲'), headers: { authorization: A } },
  { name: 'video jp actor works fallback nfo name only', method: 'GET', url: '/api/v1/video/jp_actor/works?name=' + encodeURIComponent('无关联甲'), headers: { authorization: A } },
  { name: 'video jp actor works linked filter empty no fallback', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&name=' + encodeURIComponent('演员甲') + '&genre=' + encodeURIComponent('动作'), headers: { authorization: A } },
  { name: 'video jp actor works resolution 4k', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&resolution=4k', headers: { authorization: A } },
  { name: 'video jp actor works jpTag uncensored', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&jpTag=uncensored', headers: { authorization: A } },
  { name: 'video jp actor works library movie empty', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&libraryId=vlib_movie', headers: { authorization: A } },
  { name: 'video jp actor works source del', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&sourceId=vsrc_del', headers: { authorization: A } },
  { name: 'video jp actor works source missing', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&sourceId=nope', headers: { authorization: A } },
  { name: 'video jp actor works blocked actor works', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员丙'), headers: { authorization: A } },
  { name: 'video jp actor works limit 0 default', method: 'GET', url: '/api/v1/video/jp_actor/works?key=' + encodeURIComponent('演员甲') + '&limit=0', headers: { authorization: A } },
  { name: 'video jp actor works no key name', method: 'GET', url: '/api/v1/video/jp_actor/works', headers: { authorization: A } },
  { name: 'video auto subtitle missing lib', method: 'POST', url: '/api/v1/video/library/auto_subtitle', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', enabled: true }) },
  { name: 'video auto subtitle schema empty id', method: 'POST', url: '/api/v1/video/library/auto_subtitle', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '', enabled: true }) },
  { name: 'video auto subtitle schema missing enabled', method: 'POST', url: '/api/v1/video/library/auto_subtitle', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_bdel' }) },
  { name: 'video auto subtitle enable', method: 'POST', url: '/api/v1/video/library/auto_subtitle', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_bdel', enabled: true }) },
  { name: 'video libraries after auto subtitle enable', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },
  { name: 'video auto subtitle disable', method: 'POST', url: '/api/v1/video/library/auto_subtitle', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_bdel', enabled: false }) },
  { name: 'video libraries after auto subtitle disable', method: 'GET', url: '/api/v1/video/libraries', headers: { authorization: A } },

  // ---- video 域第十三片（P3-T3m：重复视频四钥匙并查集 1 路由）
  { name: 'video duplicates library', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup', headers: { authorization: A }, before: videoDupFixtures, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates library limit 2', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&limit=2', headers: { authorization: A }, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates exclude actor cn', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&excludeActors=' + encodeURIComponent('三上悠亚'), headers: { authorization: A }, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates exclude actor en', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&excludeActors=' + encodeURIComponent('Aya Ueto'), headers: { authorization: A }, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates exclude actor unknown', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&excludeActors=unknownactor', headers: { authorization: A }, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates library empty', method: 'GET', url: '/api/v1/video/duplicates?libraryId=no_such_lib', headers: { authorization: A }, normKeys: ['tookMs', 'btime'] },
  { name: 'video duplicates limit zero schema', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&limit=0', headers: { authorization: A } },
  { name: 'video duplicates limit 501 schema', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&limit=501', headers: { authorization: A } },
  { name: 'video duplicates limit abc schema', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&limit=abc', headers: { authorization: A } },
  { name: 'video duplicates exclude too long schema', method: 'GET', url: '/api/v1/video/duplicates?libraryId=vlib_dup&excludeActors=' + 'a'.repeat(2001), headers: { authorization: A } },

  // ---- video 域第十四片（P3-T3n：影视库创建/修改 2 路由）
  { name: 'video library create schema empty name', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', path: 'newlib' }), before: videoLibraryCrudFixtures },
  { name: 'video library create spaces name', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '   ', path: 'newlib' }) },
  { name: 'video library create schema empty path', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '空路径', path: '' }) },
  { name: 'video library create schema empty sources', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '空来源', sources: [] }) },
  { name: 'video library create missing path', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '缺失', path: 'no_such_dir' }) },
  { name: 'video library create duplicate sources', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '双源重复', sources: [{ path: 'newlib2' }, { path: 'newlib2' }] }) },
  { name: 'video library create local', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: ' 新库 ', libType: 'mixed', path: 'newlib' }), normKeys: ['id', 'createdAt'], capture: { newLibId: 'id' } },
  { name: 'video library create root clash', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '重复根', path: 'newlib' }) },
  { name: 'video library create smb', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'SMB 库', connType: 'smb', host: ' nas ', share: ' media ', subPath: ' movies ', username: ' u ', password: ' pw ', libType: 'tv' }), normKeys: ['id', 'createdAt'], capture: { smbLibId: 'id' } },
  { name: 'video library create smb unc in host', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'UNC 库', connType: 'smb', host: '\\\\server\\share\\sub', share: '', subPath: 'deep' }), normKeys: ['id', 'createdAt'] },
  { name: 'video library create smb missing share', method: 'POST', url: '/api/v1/video/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '缺共享', connType: 'smb', host: 'nas' }) },
  { name: 'video library update missing lib', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', name: 'x' }) },
  { name: 'video library update schema missing id', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x' }) },
  { name: 'video library update schema empty name', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', name: '' }) },
  { name: 'video library update spaces name', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', name: '   ' }) },
  { name: 'video library update immutable type', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', libType: 'tv' }) },
  { name: 'video library update name only', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', name: ' 改名 ' }), normKeys: ['id', 'createdAt', 'lastScanAt'] },
  { name: 'video library update sources duplicate', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', sources: [{ path: 'newlib2' }, { path: 'newlib2' }] }) },
  { name: 'video library update source missing path', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', path: 'no_such_dir' }) },
  { name: 'video library update add second source', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:newLibId}}', sources: [{ path: 'newlib' }, { path: 'newlib2' }] }), normKeys: ['id', 'createdAt', 'lastScanAt'] },
  { name: 'video library update smb same source no password', method: 'POST', url: '/api/v1/video/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:smbLibId}}', connType: 'smb', host: 'nas', share: 'media', subPath: 'movies' }), normKeys: ['id', 'createdAt'] },

  // ---- video 域第十五片（P3-T3o：演员重建 + 批量演员头像 2 路由）
  { name: 'video actor rebuild schema limit 0', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb', limit: 0 }), before: videoActorRebuildFixtures },
  { name: 'video actor rebuild schema limit too large', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb', limit: 200001 }) },
  { name: 'video actor rebuild schema limit string', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb', limit: 'x' }) },
  { name: 'video actor rebuild schema libraryId number', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 123 }) },
  { name: 'video actor rebuild limit 2', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb', limit: 2 }) },
  { name: 'video actor rebuild full library', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb' }) },
  { name: 'video actor rebuild no body', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video actor rebuild empty libraryId', method: 'POST', url: '/api/v1/video/jp_actor/rebuild', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: '' }) },
  { name: 'video actor avatars schema missing names', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), before: videoActorAvatarFixtures },
  { name: 'video actor avatars schema too many names', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ names: Array.from({ length: 65 }, (_, i) => 'n' + i) }) },
  { name: 'video actor avatars schema null name', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ names: [null] }) },
  { name: 'video actor avatars empty names', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ names: [] }) },
  { name: 'video actor avatars whitespace names', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ names: ['   ', ''] }) },
  { name: 'video actor avatars batch', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_arb', names: ['三上悠亜', '  三上 悠亜  ', 'Aya Ueto', ' aya  ueto ', '无图演员', '不存在的人', '!!!', '...'] }) },
  { name: 'video actor avatars single', method: 'POST', url: '/api/v1/video/actor/avatars', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ names: ['三上悠亜'] }) },

  // ---- video 域第十六片（P3-T3p：SMB 来源探测 + stream-url 2 路由）
  { name: 'video source probe schema host too long', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ host: 'a'.repeat(129) }), before: videoProbeFixtures },
  { name: 'video source probe empty body', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video source probe empty id', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video source probe empty sourceId', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: '' }) },
  { name: 'video source probe spaces id', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '   ' }) },
  { name: 'video source probe missing source', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'nope' }) },
  { name: 'video source probe local source', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'vsrc_probe_local' }) },
  { name: 'video source probe local library', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_probe_local' }) },
  { name: 'video source probe missing library', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'video source probe host direct', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ host: '127.0.0.1' }), normKeys: ['checkedAt'] },
  { name: 'video source probe host spaces cached', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ host: ' 127.0.0.1 ' }), normKeys: ['checkedAt'] },
  { name: 'video source probe by sourceId', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceId: 'vsrc_probe_smb', host: 'ignored' }), normKeys: ['checkedAt'] },
  { name: 'video source probe by library picks smb source', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_probe', host: 'ignored' }), normKeys: ['checkedAt'] },
  { name: 'video source probe library fallback unc', method: 'POST', url: '/api/v1/video/sources/probe', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_probe_nosrc' }), normKeys: ['checkedAt'] },

  { name: 'video stream url schema missing id', method: 'GET', url: '/api/v1/video/stream-url', headers: { authorization: A } },
  { name: 'video stream url schema empty id', method: 'GET', url: '/api/v1/video/stream-url?id=', headers: { authorization: A } },
  { name: 'video stream url missing item', method: 'GET', url: '/api/v1/video/stream-url?id=nope', headers: { authorization: A } },
  { name: 'video stream url norm transcode', method: 'GET', url: '/api/v1/video/stream-url?id=su_norm', headers: { authorization: A }, normKeys: ['url'], before: videoStreamFixtures },
  { name: 'video stream url direct', method: 'GET', url: '/api/v1/video/stream-url?id=su_direct', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url direct audio normalize off', method: 'GET', url: '/api/v1/video/stream-url?id=su_direct0', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url dts 4k edge', method: 'GET', url: '/api/v1/video/stream-url?id=su_edge', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url atmos in codec', method: 'GET', url: '/api/v1/video/stream-url?id=su_atmos', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url av1 no container', method: 'GET', url: '/api/v1/video/stream-url?id=su_mod', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url hdr plus truehd', method: 'GET', url: '/api/v1/video/stream-url?id=su_hdr', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'video stream url ignores token', method: 'GET', url: '/api/v1/video/stream-url?id=su_direct&token=x', headers: { authorization: A }, normKeys: ['url'] },

  // ---- video 域第十七片（P3-T3q：trickplay index/sprite/relocate 3 路由）
  { name: 'video trickplay settings disable', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ trickplay: { enabled: false } }), before: videoTrickplayFixtures },
  { name: 'video trickplay index disabled', method: 'GET', url: '/api/v1/video/trickplay/index?id=tp1', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay sprite disabled', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=0', headers: { authorization: A } },
  { name: 'video trickplay settings enable', method: 'PUT', url: '/api/v1/video/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ trickplay: { enabled: true } }) },
  { name: 'video trickplay settings get capture root', method: 'GET', url: '/api/v1/video/settings', headers: { authorization: A }, capture: { tpRoot: 'trickplay.effectiveDir' } },
  { name: 'video trickplay index schema missing id', method: 'GET', url: '/api/v1/video/trickplay/index', headers: { authorization: A } },
  { name: 'video trickplay index schema empty id', method: 'GET', url: '/api/v1/video/trickplay/index?id=', headers: { authorization: A } },
  { name: 'video trickplay index missing item', method: 'GET', url: '/api/v1/video/trickplay/index?id=nope', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay index ready webp', method: 'GET', url: '/api/v1/video/trickplay/index?id=tp1', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay index short duration', method: 'GET', url: '/api/v1/video/trickplay/index?id=tp_short', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay index bad version', method: 'GET', url: '/api/v1/video/trickplay/index?id=tp_bad', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay index no index file', method: 'GET', url: '/api/v1/video/trickplay/index?id=tp_noidx', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video trickplay sprite schema missing id', method: 'GET', url: '/api/v1/video/trickplay/sprite?n=0', headers: { authorization: A } },
  { name: 'video trickplay sprite schema missing n', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1', headers: { authorization: A } },
  { name: 'video trickplay sprite schema n negative', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=-1', headers: { authorization: A } },
  { name: 'video trickplay sprite schema n too large', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=10000', headers: { authorization: A } },
  { name: 'video trickplay sprite schema n abc', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=abc', headers: { authorization: A } },
  { name: 'video trickplay sprite missing item', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=nope&n=0', headers: { authorization: A } },
  { name: 'video trickplay sprite n beyond sprites', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=2', headers: { authorization: A } },
  { name: 'video trickplay sprite file missing', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=1', headers: { authorization: A } },
  { name: 'video trickplay sprite webp ok', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp1&n=0', headers: { authorization: A }, headersOnly: true, checkHeaders: ['etag', 'cache-control', 'content-length'] },
  { name: 'video trickplay sprite jpg ok', method: 'GET', url: '/api/v1/video/trickplay/sprite?id=tp_jpg&n=0', headers: { authorization: A }, headersOnly: true, checkHeaders: ['etag', 'cache-control', 'content-length'] },
  { name: 'video trickplay relocate schema missing to', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video trickplay relocate schema empty to', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: '' }) },
  { name: 'video trickplay relocate schema too long', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: 'C:\\' + 'a'.repeat(399) }) },
  { name: 'video trickplay relocate spaces to', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: '   ' }) },
  { name: 'video trickplay relocate relative to', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: 'rel/tp' }) },
  { name: 'video trickplay relocate overlaps', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: '{{cap:tpRoot}}' }) },
  { name: 'video trickplay relocate ok', method: 'POST', url: '/api/v1/video/trickplay/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ to: 'C:\\colanas-tp-relocate-test' }) },

  // ---- video 域第十八片（P3-T3r：字幕列表/读取/流媒体/入队补字幕 4 路由）
  { name: 'video subtitles schema missing id', method: 'GET', url: '/api/v1/video/subtitles', headers: { authorization: A }, before: videoSubtitleFixtures },
  { name: 'video subtitles schema empty id', method: 'GET', url: '/api/v1/video/subtitles?id=', headers: { authorization: A } },
  { name: 'video subtitles missing video', method: 'GET', url: '/api/v1/video/subtitles?id=nope', headers: { authorization: A } },
  { name: 'video subtitles source offline', method: 'GET', url: '/api/v1/video/subtitles?id=sb_off', headers: { authorization: A } },
  { name: 'video subtitles source missing', method: 'GET', url: '/api/v1/video/subtitles?id=sb_out', headers: { authorization: A } },
  { name: 'video subtitles list external', method: 'GET', url: '/api/v1/video/subtitles?id=sb1', headers: { authorization: A } },
  { name: 'video subtitle schema missing params', method: 'GET', url: '/api/v1/video/subtitle', headers: { authorization: A } },
  { name: 'video subtitle schema missing name', method: 'GET', url: '/api/v1/video/subtitle?id=sb1', headers: { authorization: A } },
  { name: 'video subtitle schema empty id', method: 'GET', url: '/api/v1/video/subtitle?id=&name=movie.srt', headers: { authorization: A } },
  { name: 'video subtitle schema empty name', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=', headers: { authorization: A } },
  { name: 'video subtitle missing video', method: 'GET', url: '/api/v1/video/subtitle?id=nope&name=movie.srt', headers: { authorization: A } },
  { name: 'video subtitle source offline', method: 'GET', url: '/api/v1/video/subtitle?id=sb_off&name=movie.srt', headers: { authorization: A } },
  { name: 'video subtitle source missing', method: 'GET', url: '/api/v1/video/subtitle?id=sb_out&name=movie.srt', headers: { authorization: A } },
  { name: 'video subtitle not found name', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=nope.srt', headers: { authorization: A } },
  { name: 'video subtitle ignored txt', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=movie.txt', headers: { authorization: A } },
  { name: 'video subtitle embedded missing track', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=%23embedded%3A0', headers: { authorization: A } },
  { name: 'video subtitle srt parsed', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=movie.srt', headers: { authorization: A } },
  { name: 'video subtitle ass parsed', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=movie.zh.ass', headers: { authorization: A } },
  { name: 'video subtitle vtt parsed', method: 'GET', url: '/api/v1/video/subtitle?id=sb1&name=movie.en.vtt', headers: { authorization: A } },
  { name: 'video subtitle too large', method: 'GET', url: '/api/v1/video/subtitle?id=sb_big&name=big.srt', headers: { authorization: A } },
  { name: 'video stream schema missing id', method: 'GET', url: '/api/v1/video/stream', headers: { authorization: A } },
  { name: 'video stream schema empty id', method: 'GET', url: '/api/v1/video/stream?id=', headers: { authorization: A } },
  { name: 'video stream missing video', method: 'GET', url: '/api/v1/video/stream?id=nope', headers: { authorization: A } },
  { name: 'video stream source offline', method: 'GET', url: '/api/v1/video/stream?id=sb_off', headers: { authorization: A } },
  { name: 'video stream full file', method: 'GET', url: '/api/v1/video/stream?id=sb1', headers: { authorization: A }, checkHeaders: ['content-length', 'content-disposition', 'accept-ranges', 'cache-control', 'etag'] },
  { name: 'video stream range 2-5', method: 'GET', url: '/api/v1/video/stream?id=sb1', headers: { authorization: A, range: 'bytes=2-5' }, checkHeaders: ['content-range', 'content-length'] },
  { name: 'video stream range 0-0', method: 'GET', url: '/api/v1/video/stream?id=sb1', headers: { authorization: A, range: 'bytes=0-0' }, checkHeaders: ['content-range', 'content-length'] },
  { name: 'video stream range unsatisfiable', method: 'GET', url: '/api/v1/video/stream?id=sb1', headers: { authorization: A, range: 'bytes=100-' } },
  { name: 'video subtitle fetch library schema missing id', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video subtitle fetch library schema empty id', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video subtitle fetch library spaces id', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '   ' }) },
  { name: 'video subtitle fetch library missing lib', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'video subtitle fetch library enqueue', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_subs' }) },
  { name: 'video subtitle fetch library enqueue again', method: 'POST', url: '/api/v1/video/subtitle/fetch-library', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'vlib_subs' }) },

  // ---- video 域第十九片（P3-T3s：actor avatar GET + scrape cleanup/match 3 路由）
  { name: 'video actor avatar schema missing key', method: 'GET', url: '/api/v1/video/actor/avatar', headers: { authorization: A }, before: videoActorAvatarRouteFixtures },
  { name: 'video actor avatar schema empty key', method: 'GET', url: '/api/v1/video/actor/avatar?key=', headers: { authorization: A } },
  { name: 'video actor avatar schema spaces key', method: 'GET', url: '/api/v1/video/actor/avatar?key=%20', headers: { authorization: A } },
  { name: 'video actor avatar schema spaces name', method: 'GET', url: '/api/v1/video/actor/avatar?name=%20%20', headers: { authorization: A } },
  { name: 'video actor avatar missing actor', method: 'GET', url: '/api/v1/video/actor/avatar?key=nope', headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video actor avatar no image source', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('无图演员'), headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video actor avatar local file missing', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('缺文件演员'), headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video actor avatar cooldown', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('冷却演员'), headers: { authorization: A }, checkHeaders: ['cache-control'] },
  { name: 'video actor avatar cached jpg', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('缓存演员'), headers: { authorization: A }, checkHeaders: ['content-type', 'etag', 'cache-control'] },
  { name: 'video actor avatar cached by name', method: 'GET', url: '/api/v1/video/actor/avatar?name=' + encodeURIComponent('缓存演员'), headers: { authorization: A }, checkHeaders: ['content-type', 'etag', 'cache-control'] },
  { name: 'video actor avatar unknown ext fallback', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('未知格式演员'), headers: { authorization: A }, checkHeaders: ['content-type', 'etag', 'cache-control'] },
  { name: 'video actor avatar not modified', method: 'GET', url: '/api/v1/video/actor/avatar?key=' + encodeURIComponent('缓存演员'), headers: { authorization: A, 'if-none-match': '"cached.jpg-8-' + SYNC_FIXED_MS + '"' } },

  { name: 'video scrape cleanup schema missing id', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), before: videoScrapeOpsFixtures },
  { name: 'video scrape cleanup schema empty id', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video scrape cleanup spaces id', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '   ' }) },
  { name: 'video scrape cleanup missing row', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'video scrape cleanup row', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1' }) },
  { name: 'video item after scrape cleanup', method: 'GET', url: '/api/v1/video/item?id=sc1', headers: { authorization: A } },
  { name: 'video scrape cleanup row again', method: 'POST', url: '/api/v1/video/scrape/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1' }) },
  { name: 'video scrape match schema missing id', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ match: false }) },
  { name: 'video scrape match schema empty id', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '', match: false }) },
  { name: 'video scrape match schema missing match', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1' }) },
  { name: 'video scrape match schema string match', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1', match: 'yes' }) },
  { name: 'video scrape match missing row', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', match: false }) },
  { name: 'video scrape match false', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1', match: false }) },
  { name: 'video scrape match true', method: 'POST', url: '/api/v1/video/scrape/match', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sc1', match: true }) },

  // ---- video 域第二十片（P3-T3t：jp_rank movie/actor 2 路由）
  { name: 'video jp rank movie schema bad period', method: 'POST', url: '/api/v1/video/jp_rank/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ period: 'yearly' }), before: videoJpRankFixtures },
  { name: 'video jp rank movie daily snapshot', method: 'POST', url: '/api/v1/video/jp_rank/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video jp rank movie daily cached', method: 'POST', url: '/api/v1/video/jp_rank/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), normKeys: ['snapshotAt'] },
  { name: 'video jp rank movie weekly', method: 'POST', url: '/api/v1/video/jp_rank/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ period: 'weekly' }) },
  { name: 'video jp rank movie monthly', method: 'POST', url: '/api/v1/video/jp_rank/movie', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ period: 'monthly' }) },
  { name: 'video jp rank actor daily nested payload', method: 'POST', url: '/api/v1/video/jp_rank/actor', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video jp rank actor weekly', method: 'POST', url: '/api/v1/video/jp_rank/actor', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ period: 'weekly' }) },
  { name: 'video jp rank actor monthly', method: 'POST', url: '/api/v1/video/jp_rank/actor', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ period: 'monthly' }) },

  // ---- video 域第二十一片（P3-T3u：poster / audio-tracks 2 路由）
  { name: 'video poster schema missing id', method: 'GET', url: '/api/v1/video/poster', headers: { authorization: A }, before: videoPosterFixtures },
  { name: 'video poster schema empty id', method: 'GET', url: '/api/v1/video/poster?id=', headers: { authorization: A } },
  { name: 'video poster unknown item', method: 'GET', url: '/api/v1/video/poster?id=nope', headers: { authorization: A } },
  { name: 'video poster cached jpg', method: 'GET', url: '/api/v1/video/poster?id=vp_vid_cache', headers: { authorization: A }, checkHeaders: ['cache-control'], rawText: true },
  { name: 'video poster image item', method: 'GET', url: '/api/v1/video/poster?id=vp_img1', headers: { authorization: A }, checkHeaders: ['cache-control'], rawText: true },
  { name: 'video poster ffmpeg unavailable', method: 'GET', url: '/api/v1/video/poster?id=vp_vid_dummy', headers: { authorization: A } },
  { name: 'video poster source missing', method: 'GET', url: '/api/v1/video/poster?id=vp_vid_missing', headers: { authorization: A } },
  { name: 'video poster source offline', method: 'GET', url: '/api/v1/video/poster?id=vp_vid_off', headers: { authorization: A } },
  { name: 'video audio tracks schema missing id', method: 'GET', url: '/api/v1/video/audio-tracks', headers: { authorization: A } },
  { name: 'video audio tracks unknown item', method: 'GET', url: '/api/v1/video/audio-tracks?id=nope', headers: { authorization: A } },
  { name: 'video audio tracks source offline', method: 'GET', url: '/api/v1/video/audio-tracks?id=vp_vid_off', headers: { authorization: A } },
  { name: 'video audio tracks missing file', method: 'GET', url: '/api/v1/video/audio-tracks?id=vp_vid_missing', headers: { authorization: A } },
  { name: 'video audio tracks wav', method: 'GET', url: '/api/v1/video/audio-tracks?id=vp_vid_wav', headers: { authorization: A } },
  { name: 'video audio tracks image item', method: 'GET', url: '/api/v1/video/audio-tracks?id=vp_img1', headers: { authorization: A } },

  // ---- video 域第二十二片（P3-T3v：tmdb/search、tmdb/test 2 路由；沿用 discover 的 mock Key 走确定路径）
  { name: 'video tmdb search schema missing q', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video tmdb search schema empty q', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: '' }) },
  { name: 'video tmdb search schema long q', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'x'.repeat(201) }) },
  { name: 'video tmdb search schema bad mediaType', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'Dune', mediaType: 'book' }) },
  { name: 'video tmdb search schema year low', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'Dune', year: 1700 }) },
  { name: 'video tmdb search schema year high', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'Dune', year: 2300 }) },
  { name: 'video tmdb search blank q', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: '   ' }) },
  { name: 'video tmdb search mock movie', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'Dune' }) },
  { name: 'video tmdb search mock tv year', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'tt0137523', mediaType: 'tv', year: 2020 }) },
  { name: 'video tmdb search mock tv keywords', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: '剧', mediaType: 'tv', year: 2020 }) },
  { name: 'video tmdb search mock prefix movie id', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'movie:550' }) },
  { name: 'video tmdb search mock link tv id', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'https://www.themoviedb.org/tv/1396-breaking' }) },
  { name: 'video tmdb search mock id 404 fallback', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: '999' }) },
  { name: 'video tmdb search mock imdb empty find', method: 'POST', url: '/api/v1/video/tmdb/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'tt0137523' }) },
  { name: 'video tmdb test schema key too long', method: 'POST', url: '/api/v1/video/tmdb/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'k'.repeat(201) }) },
  { name: 'video tmdb test mock shared key', method: 'POST', url: '/api/v1/video/tmdb/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), normKeys: ['latencyMs'] },
  { name: 'video tmdb test mock blank key', method: 'POST', url: '/api/v1/video/tmdb/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: '   ' }), normKeys: ['latencyMs'] },
  { name: 'video tmdb test mock explicit key', method: 'POST', url: '/api/v1/video/tmdb/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'other-key' }), normKeys: ['latencyMs'] },

  // ---- video 域第二十三片（P3-T3w：art 1 路由）
  { name: 'video art schema missing id', method: 'GET', url: '/api/v1/video/art', headers: { authorization: A }, before: videoArtFixtures },
  { name: 'video art schema empty id', method: 'GET', url: '/api/v1/video/art?id=', headers: { authorization: A } },
  { name: 'video art schema bad kind', method: 'GET', url: '/api/v1/video/art?id=va_vid_poster&kind=logo', headers: { authorization: A } },
  { name: 'video art schema size high', method: 'GET', url: '/api/v1/video/art?id=va_vid_poster&size=2049', headers: { authorization: A } },
  { name: 'video art schema size negative', method: 'GET', url: '/api/v1/video/art?id=va_vid_poster&size=-1', headers: { authorization: A } },
  { name: 'video art unknown item', method: 'GET', url: '/api/v1/video/art?id=nope', headers: { authorization: A } },
  { name: 'video art image item', method: 'GET', url: '/api/v1/video/art?id=va_img1', headers: { authorization: A }, checkHeaders: ['cache-control'], rawText: true },
  { name: 'video art image offline', method: 'GET', url: '/api/v1/video/art?id=va_img_off', headers: { authorization: A } },
  { name: 'video art poster nfo', method: 'GET', url: '/api/v1/video/art?id=va_vid_poster', headers: { authorization: A }, checkHeaders: ['cache-control'], rawText: true },
  { name: 'video art fanart nfo', method: 'GET', url: '/api/v1/video/art?id=va_vid_poster&kind=fanart', headers: { authorization: A }, rawText: true },
  { name: 'video art thumb fallback png', method: 'GET', url: '/api/v1/video/art?id=va_vid_thumb&kind=poster', headers: { authorization: A }, rawText: true },
  { name: 'video art still filtered poster', method: 'GET', url: '/api/v1/video/art?id=va_vid_still', headers: { authorization: A } },
  { name: 'video art still fanart local fallback', method: 'GET', url: '/api/v1/video/art?id=va_vid_still&kind=fanart', headers: { authorization: A }, rawText: true },
  { name: 'video art fanart fallback poster', method: 'GET', url: '/api/v1/video/art?id=va_vid_fanart_fallback&kind=fanart', headers: { authorization: A }, rawText: true },
  { name: 'video art remote redirect', method: 'GET', url: '/api/v1/video/art?id=va_vid_remote', headers: { authorization: A }, checkHeaders: ['location'], rawText: true },
  { name: 'video art missing target redirect', method: 'GET', url: '/api/v1/video/art?id=va_vid_missing_target', headers: { authorization: A }, checkHeaders: ['location'], rawText: true },
  { name: 'video art empty file redirect', method: 'GET', url: '/api/v1/video/art?id=va_vid_empty', headers: { authorization: A }, checkHeaders: ['location'], rawText: true },
  { name: 'video art no art', method: 'GET', url: '/api/v1/video/art?id=va_vid_no_art', headers: { authorization: A } },
  { name: 'video art source offline', method: 'GET', url: '/api/v1/video/art?id=va_vid_off', headers: { authorization: A } },

  // ---- video 域第二十四片（P3-T3x：jp_actor/profile 1 路由，缓存命中确定路径）
  { name: 'video jp actor profile schema missing name', method: 'POST', url: '/api/v1/video/jp_actor/profile', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), before: videoActorProfileFixtures },
  { name: 'video jp actor profile schema empty name', method: 'POST', url: '/api/v1/video/jp_actor/profile', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '' }) },
  { name: 'video jp actor profile schema long name', method: 'POST', url: '/api/v1/video/jp_actor/profile', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x'.repeat(65) }) },
  { name: 'video jp actor profile cache hit', method: 'POST', url: '/api/v1/video/jp_actor/profile', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'Test Actor' }) },
  { name: 'video jp actor profile cache hit normalized key', method: 'POST', url: '/api/v1/video/jp_actor/profile', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '  Test   Actor ' }) },

  // ---- video 域第二十五片（P3-T3y：subtitle/test-sources 路由，仅 schema 校验，外部网络探测不纳入对照）
  { name: 'video subtitle test sources schema javUser too long', method: 'POST', url: '/api/v1/video/subtitle/test-sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ javUser: 'u'.repeat(101) }) },
  { name: 'video subtitle test sources schema javPass too long', method: 'POST', url: '/api/v1/video/subtitle/test-sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ javPass: 'p'.repeat(201) }) },
  { name: 'video subtitle test sources schema assrt too long', method: 'POST', url: '/api/v1/video/subtitle/test-sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ assrtToken: 'a'.repeat(201) }) },
  { name: 'video subtitle test sources schema openSub too long', method: 'POST', url: '/api/v1/video/subtitle/test-sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ openSubtitlesKey: 'o'.repeat(201) }) },

  // ---- video 域第二十六片（P3-T3z：subtitle/fetch 本地已有字幕与 schema 路径）
  { name: 'video subtitle fetch schema missing id', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), before: videoSubtitleFetchFixtures },
  { name: 'video subtitle fetch schema empty id', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video subtitle fetch unknown item', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'video subtitle fetch file missing', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf_off' }) },
  { name: 'video subtitle fetch beside exists', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf1' }), normKeys: ['path'] },
  { name: 'video subtitle fetch beside exists again', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf1' }), normKeys: ['path'] },
  { name: 'video subtitle fetch normal no title', method: 'POST', url: '/api/v1/video/subtitle/fetch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf_notitle' }) },
  { name: 'video scrape start schema missing id', method: 'POST', url: '/api/v1/video/scrape/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'video scrape start schema empty id', method: 'POST', url: '/api/v1/video/scrape/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'video scrape start unknown item', method: 'POST', url: '/api/v1/video/scrape/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'scrape_missing' }) },
  { name: 'video scrape start excluded', method: 'POST', url: '/api/v1/video/scrape/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf_excluded' }) },
  { name: 'video scrape start library disabled', method: 'POST', url: '/api/v1/video/scrape/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'sf1' }) },
  { name: 'video scrape batch schema limit low', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'video scrape batch schema id empty', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [''] }) },
  { name: 'video scrape batch empty library', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_nonexistent' }) },
  { name: 'video scrape batch excluded', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['sf_excluded'] }) },
  { name: 'video scrape batch library disabled', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['sf1'] }) },
  { name: 'video scrape batch unknown item', method: 'POST', url: '/api/v1/video/scrape/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['scrape_missing'] }) },
  { name: 'video jp sources test schema code too long', method: 'POST', url: '/api/v1/video/jp_sources/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ code: 'X'.repeat(41) }) },
  { name: 'video scan schema limit low', method: 'POST', url: '/api/v1/video/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'video scan schema limit high', method: 'POST', url: '/api/v1/video/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 200001 }) },
  { name: 'video scan library not found', method: 'POST', url: '/api/v1/video/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'vlib_nonexistent' }) },

  // ---- videoPlayer 域（P3-T4a：HLS 会话路由校验与错误分支）
  { name: 'player session create schema missing id', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'player session create schema empty id', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '' }) },
  { name: 'player session create schema bad preset', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x', preset: 'bogus' }) },
  { name: 'player session create schema bad codec', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x', codec: 'vp9' }) },
  { name: 'player session create schema lead high', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x', leadMinutes: 61 }) },
  { name: 'player session create schema audioIndex negative', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x', audioIndex: -1 }) },
  { name: 'player session create unknown item', method: 'POST', url: '/api/v1/player/sessions', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'player session get schema missing id', method: 'GET', url: '/api/v1/player/sessions', headers: { authorization: A } },
  { name: 'player session get schema empty id', method: 'GET', url: '/api/v1/player/sessions?id=', headers: { authorization: A } },
  { name: 'player session get schema pos negative', method: 'GET', url: '/api/v1/player/sessions?id=nope&pos=-1', headers: { authorization: A } },
  { name: 'player session get schema pos nan', method: 'GET', url: '/api/v1/player/sessions?id=nope&pos=abc', headers: { authorization: A } },
  { name: 'player session get unknown session', method: 'GET', url: '/api/v1/player/sessions?id=nope', headers: { authorization: A } },
  { name: 'player hls missing token', method: 'GET', url: '/api/v1/player/hls/00000000-0000-0000-0000-000000000000/index.m3u8', headers: {} },
  { name: 'player hls wrong session token', method: 'GET', url: '/api/v1/player/hls/00000000-0000-0000-0000-000000000000/index.m3u8?t=' + makeToken(['video:read'], 'hls:11111111-1111-1111-1111-111111111111'), headers: {} },
  { name: 'player hls wrong scope token', method: 'GET', url: '/api/v1/player/hls/00000000-0000-0000-0000-000000000000/index.m3u8?t=' + makeToken(['video:write'], 'hls:00000000-0000-0000-0000-000000000000'), headers: {} },
  { name: 'player hls bad file', method: 'GET', url: '/api/v1/player/hls/00000000-0000-0000-0000-000000000000/evil.txt?t=' + makeToken(['video:read'], 'hls:00000000-0000-0000-0000-000000000000'), headers: {} },
  { name: 'player hls unknown session', method: 'GET', url: '/api/v1/player/hls/00000000-0000-0000-0000-000000000000/index.m3u8?t=' + makeToken(['video:read'], 'hls:00000000-0000-0000-0000-000000000000'), headers: {} },
  { name: 'player hls invalid session id', method: 'GET', url: '/api/v1/player/hls/not-a-uuid/index.m3u8?t=' + makeToken(['video:read'], 'hls:not-a-uuid'), headers: {} },
  
  // ---- music 域（P3-T4b：36 条 OpenAPI + 43 条 hidden compat 路由；夹具见 musicFixtures）
  // 夹具：2 曲库 / 6 曲目（含 1 首同名重复供 dedupe）/ 3 歌单 / 3 合集 / 收藏 / 播放记录 + 一份旁挂 LRC
  { name: 'music libraries list', method: 'GET', url: '/api/v1/music/libraries', headers: { authorization: A }, before: musicFixtures },
  { name: 'music stats', method: 'GET', url: '/api/v1/music/stats', headers: { authorization: A } },
  { name: 'music list default', method: 'GET', url: '/api/v1/music/list', headers: { authorization: A } },
  { name: 'music list limit2 page1', method: 'GET', url: '/api/v1/music/list?limit=2', headers: { authorization: A }, capture: { mcur1: 'nextCursor' } },
  { name: 'music list limit2 page2', method: 'GET', url: '/api/v1/music/list?limit=2&cursor={{cap:mcur1}}', headers: { authorization: A } },
  { name: 'music list sort year desc', method: 'GET', url: '/api/v1/music/list?sort=year&order=desc', headers: { authorization: A } },
  { name: 'music list sort duration asc limit2 page1', method: 'GET', url: '/api/v1/music/list?sort=duration&order=asc&limit=2', headers: { authorization: A }, capture: { mdur1: 'nextCursor' } },
  { name: 'music list sort duration asc limit2 page2', method: 'GET', url: '/api/v1/music/list?sort=duration&order=asc&limit=2&cursor={{cap:mdur1}}', headers: { authorization: A } },
  { name: 'music list sort artist desc', method: 'GET', url: '/api/v1/music/list?sort=artist&order=desc', headers: { authorization: A } },
  { name: 'music list sort created desc', method: 'GET', url: '/api/v1/music/list?sort=created&order=desc', headers: { authorization: A } },
  { name: 'music list sort album asc', method: 'GET', url: '/api/v1/music/list?sort=album', headers: { authorization: A } },
  { name: 'music list filter artist', method: 'GET', url: '/api/v1/music/list?artist=' + encodeURIComponent('周杰伦'), headers: { authorization: A } },
  { name: 'music list filter album', method: 'GET', url: '/api/v1/music/list?album=' + encodeURIComponent('叶惠美'), headers: { authorization: A } },
  { name: 'music list filter albumArtist', method: 'GET', url: '/api/v1/music/list?albumArtist=Adele', headers: { authorization: A } },
  { name: 'music list filter genre', method: 'GET', url: '/api/v1/music/list?genre=Pop', headers: { authorization: A } },
  { name: 'music list filter year', method: 'GET', url: '/api/v1/music/list?year=2004', headers: { authorization: A } },
  { name: 'music list filter libraryId ml1', method: 'GET', url: '/api/v1/music/list?libraryId=ml1', headers: { authorization: A } },
  { name: 'music list filter libraryId ml2 empty', method: 'GET', url: '/api/v1/music/list?libraryId=ml2', headers: { authorization: A } },
  { name: 'music list filter libraryId unknown', method: 'GET', url: '/api/v1/music/list?libraryId=nope', headers: { authorization: A } },
  { name: 'music list q pinyin', method: 'GET', url: '/api/v1/music/list?q=qingtian', headers: { authorization: A } },
  { name: 'music list q chinese', method: 'GET', url: '/api/v1/music/list?q=' + encodeURIComponent('周杰伦'), headers: { authorization: A } },
  { name: 'music list q hello', method: 'GET', url: '/api/v1/music/list?q=hello', headers: { authorization: A } },
  { name: 'music list q no match', method: 'GET', url: '/api/v1/music/list?q=zzznomatch', headers: { authorization: A } },
  { name: 'music list q blank ignored', method: 'GET', url: '/api/v1/music/list?q=%20%20', headers: { authorization: A } },
  { name: 'music list invalid cursor', method: 'GET', url: '/api/v1/music/list?cursor=not-base64!!', headers: { authorization: A } },
  { name: 'music list schema limit 0', method: 'GET', url: '/api/v1/music/list?limit=0', headers: { authorization: A } },
  { name: 'music list schema bad sort', method: 'GET', url: '/api/v1/music/list?sort=bogus', headers: { authorization: A } },
  { name: 'music list schema bad order', method: 'GET', url: '/api/v1/music/list?order=sideways', headers: { authorization: A } },
  { name: 'music list schema year negative', method: 'GET', url: '/api/v1/music/list?year=-1', headers: { authorization: A } },
  { name: 'music albums default', method: 'GET', url: '/api/v1/music/albums', headers: { authorization: A } },
  { name: 'music albums sort tracks', method: 'GET', url: '/api/v1/music/albums?sort=tracks', headers: { authorization: A } },
  { name: 'music albums sort year', method: 'GET', url: '/api/v1/music/albums?sort=year', headers: { authorization: A } },
  { name: 'music albums q', method: 'GET', url: '/api/v1/music/albums?q=' + encodeURIComponent('周'), headers: { authorization: A } },
  { name: 'music albums libraryId ml2', method: 'GET', url: '/api/v1/music/albums?libraryId=ml2', headers: { authorization: A } },
  { name: 'music albums limit 1', method: 'GET', url: '/api/v1/music/albums?limit=1', headers: { authorization: A } },
  { name: 'music artists default', method: 'GET', url: '/api/v1/music/artists', headers: { authorization: A } },
  { name: 'music artists sort tracks', method: 'GET', url: '/api/v1/music/artists?sort=tracks', headers: { authorization: A } },
  { name: 'music artists q', method: 'GET', url: '/api/v1/music/artists?q=adele', headers: { authorization: A } },
  { name: 'music item mt1', method: 'GET', url: '/api/v1/music/item?id=mt1', headers: { authorization: A } },
  { name: 'music item unknown', method: 'GET', url: '/api/v1/music/item?id=nope', headers: { authorization: A } },
  { name: 'music item schema missing id', method: 'GET', url: '/api/v1/music/item', headers: { authorization: A } },
  { name: 'music folders ml1', method: 'GET', url: '/api/v1/music/folders?libraryId=ml1', headers: { authorization: A } },
  { name: 'music folders ml1 dir albumA', method: 'GET', url: '/api/v1/music/folders?libraryId=ml1&dir=albumA', headers: { authorization: A } },
  { name: 'music folders ml1 dir trailing slash', method: 'GET', url: '/api/v1/music/folders?libraryId=ml1&dir=albumA%2F', headers: { authorization: A } },
  { name: 'music folders ml1 dir dotdot', method: 'GET', url: '/api/v1/music/folders?libraryId=ml1&dir=..%2Fx', headers: { authorization: A } },
  { name: 'music folders unknown lib', method: 'GET', url: '/api/v1/music/folders?libraryId=nope', headers: { authorization: A } },
  { name: 'music folders schema missing libraryId', method: 'GET', url: '/api/v1/music/folders', headers: { authorization: A } },
  { name: 'music lyrics mt1 sidecar', method: 'GET', url: '/api/v1/music/lyrics?id=mt1', headers: { authorization: A } },
  { name: 'music lyrics mt1 lang zh', method: 'GET', url: '/api/v1/music/lyrics?id=mt1&lang=zh', headers: { authorization: A } },
  { name: 'music lyrics mt4 no file', method: 'GET', url: '/api/v1/music/lyrics?id=mt4', headers: { authorization: A } },
  { name: 'music lyrics unknown', method: 'GET', url: '/api/v1/music/lyrics?id=nope', headers: { authorization: A } },
  { name: 'music lyrics schema missing id', method: 'GET', url: '/api/v1/music/lyrics', headers: { authorization: A } },
  { name: 'music cache stats', method: 'GET', url: '/api/v1/music/cache', headers: { authorization: A } },
  { name: 'music favorites ids', method: 'GET', url: '/api/v1/music/favorites/ids', headers: { authorization: A } },
  { name: 'music favorites list', method: 'GET', url: '/api/v1/music/favorites', headers: { authorization: A } },
  { name: 'music history', method: 'GET', url: '/api/v1/music/history', headers: { authorization: A } },
  { name: 'music history limit 1', method: 'GET', url: '/api/v1/music/history?limit=1', headers: { authorization: A } },
  { name: 'music history schema limit 0', method: 'GET', url: '/api/v1/music/history?limit=0', headers: { authorization: A } },
  { name: 'music playlists list', method: 'GET', url: '/api/v1/music/playlists', headers: { authorization: A } },
  { name: 'music playlists items pl1', method: 'GET', url: '/api/v1/music/playlists/items?playlistId=pl1', headers: { authorization: A } },
  { name: 'music playlists items unknown', method: 'GET', url: '/api/v1/music/playlists/items?playlistId=nope', headers: { authorization: A } },
  { name: 'music playlists items schema missing', method: 'GET', url: '/api/v1/music/playlists/items', headers: { authorization: A } },
  { name: 'music auto playlists', method: 'GET', url: '/api/v1/music/auto-playlists', headers: { authorization: A } },
  { name: 'music auto playlist recent_added', method: 'GET', url: '/api/v1/music/auto-playlist?kind=recent_added', headers: { authorization: A } },
  { name: 'music auto playlist recently_played', method: 'GET', url: '/api/v1/music/auto-playlist?kind=recently_played', headers: { authorization: A } },
  { name: 'music auto playlist most_played', method: 'GET', url: '/api/v1/music/auto-playlist?kind=most_played', headers: { authorization: A } },
  { name: 'music auto playlist never_played', method: 'GET', url: '/api/v1/music/auto-playlist?kind=never_played', headers: { authorization: A } },
  { name: 'music auto playlist limit1', method: 'GET', url: '/api/v1/music/auto-playlist?kind=recent_added&limit=1', headers: { authorization: A } },
  { name: 'music auto playlist kind bogus', method: 'GET', url: '/api/v1/music/auto-playlist?kind=bogus', headers: { authorization: A } },
  { name: 'music auto playlist schema missing kind', method: 'GET', url: '/api/v1/music/auto-playlist', headers: { authorization: A } },
  { name: 'music collections list', method: 'GET', url: '/api/v1/music/collections', headers: { authorization: A } },
  { name: 'music collections items col1', method: 'GET', url: '/api/v1/music/collections/items?id=col1', headers: { authorization: A } },
  { name: 'music collections items unknown', method: 'GET', url: '/api/v1/music/collections/items?id=nope', headers: { authorization: A } },
  { name: 'music collections items schema missing id', method: 'GET', url: '/api/v1/music/collections/items', headers: { authorization: A } },
  { name: 'music cover unknown id', method: 'GET', url: '/api/v1/music/cover?id=nope', headers: { authorization: A } },
  { name: 'music cover schema missing id', method: 'GET', url: '/api/v1/music/cover', headers: { authorization: A } },
  { name: 'music stream url unknown id', method: 'GET', url: '/api/v1/music/stream-url?id=nope', headers: { authorization: A } },
  { name: 'music stream url schema missing id', method: 'GET', url: '/api/v1/music/stream-url', headers: { authorization: A } },
  { name: 'music stream schema missing id', method: 'GET', url: '/api/v1/music/stream', headers: {} },
  { name: 'music favorite schema missing id', method: 'POST', url: '/api/v1/music/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ favorite: true }) },
  { name: 'music favorite schema bad bool', method: 'POST', url: '/api/v1/music/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'mt1', favorite: 'yes' }) },
  { name: 'music play schema missing id', method: 'POST', url: '/api/v1/music/play', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music library create schema empty obj', method: 'POST', url: '/api/v1/music/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music library create schema empty name', method: 'POST', url: '/api/v1/music/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', path: 'x' }) },
  { name: 'music library remove schema missing id', method: 'POST', url: '/api/v1/music/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music library remove unknown', method: 'POST', url: '/api/v1/music/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'music scan schema limit 0', method: 'POST', url: '/api/v1/music/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'music scan unknown library', method: 'POST', url: '/api/v1/music/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nope' }) },
  { name: 'music scan enqueue unknown library', method: 'POST', url: '/api/v1/music/scan/enqueue', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'nope' }) },
  { name: 'music cache clear', method: 'POST', url: '/api/v1/music/cache/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist create schema empty obj', method: 'POST', url: '/api/v1/music/playlists', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist create schema empty name', method: 'POST', url: '/api/v1/music/playlists', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '' }) },
  { name: 'music playlist add schema empty obj', method: 'POST', url: '/api/v1/music/playlists/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist add schema empty trackIds', method: 'POST', url: '/api/v1/music/playlists/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ playlistId: 'pl1', trackIds: [] }) },
  { name: 'music playlist add unknown playlist', method: 'POST', url: '/api/v1/music/playlists/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ playlistId: 'nope', trackIds: ['mt1'] }) },
  { name: 'music playlist remove schema empty obj', method: 'POST', url: '/api/v1/music/playlists/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist rename schema empty obj', method: 'POST', url: '/api/v1/music/playlists/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist rename unknown', method: 'POST', url: '/api/v1/music/playlists/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ playlistId: 'nope', name: 'x' }) },
  { name: 'music playlist delete schema empty obj', method: 'POST', url: '/api/v1/music/playlists/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music playlist delete unknown', method: 'POST', url: '/api/v1/music/playlists/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ playlistId: 'nope' }) },
  { name: 'music collection create schema empty paths', method: 'POST', url: '/api/v1/music/collections', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x', paths: [] }) },
  { name: 'music collection create schema missing paths', method: 'POST', url: '/api/v1/music/collections', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x' }) },
  { name: 'music collection update schema missing id', method: 'POST', url: '/api/v1/music/collections/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x' }) },
  { name: 'music collection update unknown', method: 'POST', url: '/api/v1/music/collections/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', name: 'x' }) },
  { name: 'music collection remove schema missing id', method: 'POST', url: '/api/v1/music/collections/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music collection remove unknown', method: 'POST', url: '/api/v1/music/collections/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'music auth missing token', method: 'GET', url: '/api/v1/music/list', headers: {} },
  { name: 'music auth read scope list ok', method: 'GET', url: '/api/v1/music/list?limit=1', headers: { authorization: 'Bearer ' + makeToken(['music:read']) } },
  { name: 'music auth read scope create forbidden', method: 'POST', url: '/api/v1/music/libraries', headers: { authorization: 'Bearer ' + makeToken(['music:read']), 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x', path: 'x' }) },
  { name: 'music compat read scope delete forbidden', method: 'POST', url: '/api/v1/music/compat/delete', headers: { authorization: 'Bearer ' + makeToken(['music:read']), 'content-type': JSON_CT }, body: JSON.stringify({}) },

  // ---- music compat hidden 路由（43 条）
  { name: 'music compat list default', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat list page2 size2', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ page: 2, pageSize: 2 }) },
  { name: 'music compat list search chinese', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: '周杰伦' }) },
  { name: 'music compat list search pinyin', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: 'qingtian' }) },
  { name: 'music compat list search no match', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: 'zzznomatch' }) },
  { name: 'music compat list artists filter', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ artists: ['周杰伦'] }) },
  { name: 'music compat list albums filter', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albums: ['叶惠美'] }) },
  { name: 'music compat list genres filter', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ genres: ['Pop'] }) },
  { name: 'music compat list favorite only', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ is_favorite: 1 }) },
  { name: 'music compat list history', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ isHistory: 1 }) },
  { name: 'music compat list playlist 1', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ listId: 1 }) },
  { name: 'music compat list collection 1', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ collectionId: 1 }) },
  { name: 'music compat list collection 2 nope dir', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ collectionId: 2 }) },
  { name: 'music compat list source music', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceList: ['music'] }) },
  { name: 'music compat list source unknown', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sourceList: ['nope'] }) },
  { name: 'music compat list sort year desc', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'year', sortOrder: 'desc' }) },
  { name: 'music compat list sort duration asc size2', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'duration', sortOrder: 'asc', pageSize: 2 }) },
  { name: 'music compat list sort album desc', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'album', sortOrder: 'desc' }) },
  { name: 'music compat list dedupe', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ dedupe: 1 }) },
  { name: 'music compat list dedupe slim', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ dedupe: 1, fields: 'slim' }) },
  { name: 'music compat list hot artist', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'hot', artists: ['周杰伦'] }) },
  { name: 'music compat list hot no artist', method: 'POST', url: '/api/v1/music/compat/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'hot' }) },
  { name: 'music compat list count default', method: 'POST', url: '/api/v1/music/compat/list/count', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat list count search', method: 'POST', url: '/api/v1/music/compat/list/count', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: '周杰伦' }) },
  { name: 'music compat list count favorite', method: 'POST', url: '/api/v1/music/compat/list/count', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ is_favorite: 1 }) },
  { name: 'music compat detail by indexId 1', method: 'POST', url: '/api/v1/music/compat/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ indexId: 1 }) },
  { name: 'music compat detail by filePath', method: 'POST', url: '/api/v1/music/compat/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ filePath: 'music/albumA/01 - 晴天.flac' }) },
  { name: 'music compat detail unknown', method: 'POST', url: '/api/v1/music/compat/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ indexId: 999 }) },
  { name: 'music compat detail empty body', method: 'POST', url: '/api/v1/music/compat/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat delete unknown', method: 'POST', url: '/api/v1/music/compat/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ indexId: 999 }) },
  { name: 'music compat album list default', method: 'POST', url: '/api/v1/music/compat/album/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat album list search', method: 'POST', url: '/api/v1/music/compat/album/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: '周' }) },
  { name: 'music compat album list size2', method: 'POST', url: '/api/v1/music/compat/album/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ pageSize: 2 }) },
  { name: 'music compat artist list default', method: 'POST', url: '/api/v1/music/compat/artist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat artist list sort count', method: 'POST', url: '/api/v1/music/compat/artist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ sortBy: 'count' }) },
  { name: 'music compat album detail', method: 'POST', url: '/api/v1/music/compat/album/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '叶惠美', artist: '周杰伦' }) },
  { name: 'music compat album detail unknown', method: 'POST', url: '/api/v1/music/compat/album/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '不存在', artist: '周杰伦' }) },
  { name: 'music compat artist detail', method: 'POST', url: '/api/v1/music/compat/artist/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '周杰伦' }) },
  { name: 'music compat artist detail unknown', method: 'POST', url: '/api/v1/music/compat/artist/detail', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '不存在' }) },
  { name: 'music compat lastfm config get', method: 'GET', url: '/api/v1/music/compat/lastfm/config', headers: { authorization: A } },
  { name: 'music compat lastfm test no key', method: 'POST', url: '/api/v1/music/compat/lastfm/test', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm cache clear', method: 'POST', url: '/api/v1/music/compat/lastfm/cache/clear', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm link start unconfigured', method: 'POST', url: '/api/v1/music/compat/lastfm/link/start', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm link complete empty', method: 'POST', url: '/api/v1/music/compat/lastfm/link/complete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm link resume empty', method: 'POST', url: '/api/v1/music/compat/lastfm/link/resume', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm link unlink', method: 'POST', url: '/api/v1/music/compat/lastfm/link/unlink', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lastfm link status', method: 'GET', url: '/api/v1/music/compat/lastfm/link/status', headers: { authorization: A } },
  { name: 'music compat lastfm scrobble unlinked', method: 'POST', url: '/api/v1/music/compat/lastfm/scrobble', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ artist: 'A', track: 'B' }) },
  { name: 'music compat lastfm now playing unlinked', method: 'POST', url: '/api/v1/music/compat/lastfm/now-playing', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ artist: 'A', track: 'B' }) },
  { name: 'music compat lastfm callback no token json', method: 'GET', url: '/api/v1/music/compat/lastfm/link/callback?format=json', headers: {} },
  { name: 'music compat lastfm callback bogus token json', method: 'GET', url: '/api/v1/music/compat/lastfm/link/callback?token=bogus&format=json', headers: {} },
  { name: 'music compat lastfm callback bogus token html', method: 'GET', url: '/api/v1/music/compat/lastfm/link/callback?token=bogus', headers: {} },
  { name: 'music compat lastfm callback no token html', method: 'GET', url: '/api/v1/music/compat/lastfm/link/callback', headers: {} },
  { name: 'music compat playlist list default', method: 'POST', url: '/api/v1/music/compat/playlist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat playlist list search', method: 'POST', url: '/api/v1/music/compat/playlist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: '晨跑' }) },
  { name: 'music compat playlist list page2 size1', method: 'POST', url: '/api/v1/music/compat/playlist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ page: 2, pageSize: 1 }) },
  { name: 'music compat playlist list search no match', method: 'POST', url: '/api/v1/music/compat/playlist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ search: 'zzznomatch' }) },
  { name: 'music compat playlist update unknown', method: 'POST', url: '/api/v1/music/compat/playlist/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999, name: 'x' }) },
  { name: 'music compat playlist delete not owner', method: 'POST', url: '/api/v1/music/compat/playlist/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 3 }) },
  { name: 'music compat playlist index add unknown', method: 'POST', url: '/api/v1/music/compat/playlist/index/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ list_id: 999, index_ids: [1] }) },
  { name: 'music compat playlist index remove unknown', method: 'POST', url: '/api/v1/music/compat/playlist/index/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ list_id: 999, index_ids: [1] }) },
  { name: 'music compat collection list default', method: 'POST', url: '/api/v1/music/compat/collection/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat collection list keyword', method: 'POST', url: '/api/v1/music/compat/collection/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ keyword: '周杰伦' }) },
  { name: 'music compat collection list keyword no match', method: 'POST', url: '/api/v1/music/compat/collection/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ keyword: 'zzznomatch' }) },
  { name: 'music compat collection get 1', method: 'POST', url: '/api/v1/music/compat/collection/get', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 1 }) },
  { name: 'music compat collection get 2', method: 'POST', url: '/api/v1/music/compat/collection/get', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 2 }) },
  { name: 'music compat collection get 3 not owner', method: 'POST', url: '/api/v1/music/compat/collection/get', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 3 }) },
  { name: 'music compat collection update unknown', method: 'POST', url: '/api/v1/music/compat/collection/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999, name: 'x' }) },
  { name: 'music compat collection delete unknown', method: 'POST', url: '/api/v1/music/compat/collection/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999 }) },
  { name: 'music compat favorite batch already fav', method: 'POST', url: '/api/v1/music/compat/favorite/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ index_ids: [1], is_favorite: true }) },
  { name: 'music compat favorite batch not fav unfav', method: 'POST', url: '/api/v1/music/compat/favorite/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ index_ids: [3], is_favorite: false }) },
  { name: 'music compat favorite batch unknown', method: 'POST', url: '/api/v1/music/compat/favorite/batch', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ index_ids: [999], is_favorite: true }) },
  { name: 'music compat history refresh empty', method: 'POST', url: '/api/v1/music/compat/history/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat history refresh unknown', method: 'POST', url: '/api/v1/music/compat/history/refresh', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ indexId: 999 }) },
  { name: 'music compat lyric search empty', method: 'POST', url: '/api/v1/music/compat/lyric/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lyric set empty', method: 'POST', url: '/api/v1/music/compat/lyric/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat lyric set', method: 'POST', url: '/api/v1/music/compat/lyric/set', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ musicPath: 'music/albumC/02 - Someone Like You.mp3', lrc: '[00:02.00]Hello from test\n[00:06.00]第二行\n' }) },
  { name: 'music lyrics mt5 after lyric set', method: 'GET', url: '/api/v1/music/lyrics?id=mt5', headers: { authorization: A } },
  { name: 'music compat source list', method: 'POST', url: '/api/v1/music/compat/source/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat source update unknown', method: 'POST', url: '/api/v1/music/compat/source/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999, path: 'music' }) },
  { name: 'music compat source update escape', method: 'POST', url: '/api/v1/music/compat/source/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 2, path: '../escape' }) },
  { name: 'music compat source update flags', method: 'POST', url: '/api/v1/music/compat/source/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 2, scan_when_start: 1, scan_when_change: 0, scan_interval_ms: 3600000 }) },
  { name: 'music compat source list after update', method: 'POST', url: '/api/v1/music/compat/source/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat source delete unknown', method: 'POST', url: '/api/v1/music/compat/source/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999 }) },
  { name: 'music compat source scan unknown', method: 'POST', url: '/api/v1/music/compat/source/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999 }) },
  { name: 'music compat source relocate missing new_path', method: 'POST', url: '/api/v1/music/compat/source/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 2 }) },
  { name: 'music compat source relocate unknown', method: 'POST', url: '/api/v1/music/compat/source/relocate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 999, new_path: 'music' }) },
  { name: 'music compat cover unknown', method: 'GET', url: '/api/v1/music/compat/cover?path=nope', headers: { authorization: A } },
  { name: 'music compat cover missing file', method: 'GET', url: '/api/v1/music/compat/cover?path=' + encodeURIComponent('music/albumA/01 - 晴天.flac'), headers: { authorization: A } },
  { name: 'music compat stream unknown', method: 'GET', url: '/api/v1/music/compat/stream?path=nope', headers: { authorization: A } },
  { name: 'music compat stream missing file', method: 'GET', url: '/api/v1/music/compat/stream?path=' + encodeURIComponent('music/albumA/01 - 晴天.flac'), headers: { authorization: A } },
  { name: 'music compat playlist update rename', method: 'POST', url: '/api/v1/music/compat/playlist/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 1, name: '晨跑歌单改' }) },
  { name: 'music compat playlist list after rename', method: 'POST', url: '/api/v1/music/compat/playlist/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'music compat playlist index add', method: 'POST', url: '/api/v1/music/compat/playlist/index/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ list_id: 2, index_ids: [5, 6] }) },
  { name: 'music compat playlist index add again', method: 'POST', url: '/api/v1/music/compat/playlist/index/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ list_id: 2, index_ids: [5, 6] }) },
  { name: 'music compat playlist index remove', method: 'POST', url: '/api/v1/music/compat/playlist/index/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ list_id: 2, index_ids: [5] }) },
  { name: 'music playlists items pl2 after compat ops', method: 'GET', url: '/api/v1/music/playlists/items?playlistId=pl2', headers: { authorization: A } },
  { name: 'music favorite add mt2', method: 'POST', url: '/api/v1/music/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'mt2', favorite: true }) },
  { name: 'music favorites ids after add', method: 'GET', url: '/api/v1/music/favorites/ids', headers: { authorization: A } },
  { name: 'music favorite remove mt2', method: 'POST', url: '/api/v1/music/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'mt2', favorite: false }) },
  { name: 'music playlists rename pl1', method: 'POST', url: '/api/v1/music/playlists/rename', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ playlistId: 'pl1', name: '晨跑歌单2' }) },
  { name: 'music playlists list after rename', method: 'GET', url: '/api/v1/music/playlists', headers: { authorization: A } },
  // ---- P3-T5 pt 域 ----
  { name: 'pt sites list initial', method: 'GET', url: '/api/v1/pt/sites', headers: { authorization: A }, before: ptFixtures },
  { name: 'pt site test missing', method: 'POST', url: '/api/v1/pt/sites/no-such/test', headers: { authorization: A } },
  { name: 'pt site test mteam no credential', method: 'POST', url: '/api/v1/pt/sites/pts_mt/test', headers: { authorization: A }, normKeys: ['elapsedMs'] },
  { name: 'pt site test html no credential', method: 'POST', url: '/api/v1/pt/sites/pts_html/test', headers: { authorization: A }, normKeys: ['elapsedMs'] },
  { name: 'pt sites list after tests', method: 'GET', url: '/api/v1/pt/sites', headers: { authorization: A }, normKeys: ['lastTestAt'] },
  { name: 'pt site upsert update', method: 'POST', url: '/api/v1/pt/sites/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'pts_mt', name: 'M-Team 二号', priority: 15 }) },
  { name: 'pt site upsert bad baseUrl', method: 'POST', url: '/api/v1/pt/sites/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'pts_mt', baseUrl: 'ftp://bad' }) },
  { name: 'pt site upsert missing baseUrl', method: 'POST', url: '/api/v1/pt/sites/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新站缺地址' }) },
  { name: 'pt site upsert update missing', method: 'POST', url: '/api/v1/pt/sites/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', name: 'x' }) },
  { name: 'pt site upsert create disabled', method: 'POST', url: '/api/v1/pt/sites/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新站', baseUrl: 'https://new.invalid/', kind: 'mteam', enabled: false, priority: 40, timeoutMs: 5000 }) },
  { name: 'pt sites list after create', method: 'GET', url: '/api/v1/pt/sites', headers: { authorization: A }, normKeys: ['id', 'lastTestAt'] },
  { name: 'pt limit rules default', method: 'GET', url: '/api/v1/pt/limit-rules', headers: { authorization: A } },
  { name: 'pt limit rules set', method: 'POST', url: '/api/v1/pt/limit-rules', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ items: [{ id: ' light ', name: ' 低负载 ', downMB: 10.26, upMB: 0, preset: true }, { id: 'light', name: '重复', downMB: 1, upMB: 1, preset: false }, { id: 'zero', name: '全零', downMB: 0, upMB: 0, preset: false }, { id: 'seed', name: '做种优先', downMB: 0, upMB: 1.55, preset: false }, { id: 'reserve', name: '保留带宽这是一条非常非常长的规则名称超过二十个字', downMB: 5.04, upMB: 0.55, preset: false }, { id: '', name: '空 id', downMB: 1, upMB: 1, preset: false }] }) },
  { name: 'pt limit rules get after set', method: 'GET', url: '/api/v1/pt/limit-rules', headers: { authorization: A } },
  { name: 'pt download settings default', method: 'GET', url: '/api/v1/pt/download/settings', headers: { authorization: A } },
  { name: 'pt download settings unknown movie lib', method: 'POST', url: '/api/v1/pt/download/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ movieLibraryId: 'no-such-lib' }) },
  { name: 'pt download settings unknown tv lib', method: 'POST', url: '/api/v1/pt/download/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ tvLibraryId: 'no-such-tv' }) },
  { name: 'pt download settings movie lib escape', method: 'POST', url: '/api/v1/pt/download/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ movieLibraryId: 'libEsc' }) },
  { name: 'pt download settings tv lib escape', method: 'POST', url: '/api/v1/pt/download/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ tvLibraryId: 'libEsc' }) },  { name: 'pt download settings set', method: 'POST', url: '/api/v1/pt/download/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ movieLibraryId: 'libA', tvLibraryId: 'libB', siteIds: ['pts_mt'], quality: '1080p', hdr: 'hdr', audioLangs: ['zh', 'en', 'zh', '', ' en '], maxSizeBytes: 1000, minSeeders: 4, excludedKeywords: ['cam', 'ts'], scanIntervalMin: 30, autoDownload: false }) },
  { name: 'pt download settings get after set', method: 'GET', url: '/api/v1/pt/download/settings', headers: { authorization: A } },
  { name: 'pt subscriptions list initial', method: 'GET', url: '/api/v1/pt/subscriptions', headers: { authorization: A } },
  { name: 'pt subscription upsert create', method: 'POST', url: '/api/v1/pt/subscriptions/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mediaTitle: '默认筛选订阅', mediaType: 'tv', season: 2, mediaYear: '2024', posterPath: '/p2.jpg', libraryId: 'libB' }) },
  { name: 'pt subscriptions list after create', method: 'GET', url: '/api/v1/pt/subscriptions', headers: { authorization: A }, normKeys: ['id'], capture: { ptSubNew: 'items.0.id' } },
  { name: 'pt subscription upsert update', method: 'POST', url: '/api/v1/pt/subscriptions/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:ptSubNew}}', mediaTitle: '改订阅', mediaType: 'movie', season: 1, quality: '4k', hdr: 'dolby', resolutionOrder: ['4k', '1080p'], audioLangs: [], minSeeders: 9, maxSizeBytes: 0, excludedKeywords: ['x'], enabled: false }) },
  { name: 'pt subscriptions list after update', method: 'GET', url: '/api/v1/pt/subscriptions', headers: { authorization: A }, normKeys: ['id'] },
  { name: 'pt subscription delete created', method: 'POST', url: '/api/v1/pt/subscriptions/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:ptSubNew}}' }) },
  { name: 'pt subscriptions list after delete', method: 'GET', url: '/api/v1/pt/subscriptions', headers: { authorization: A }, normKeys: ['id'] },
  { name: 'pt subscription run unknown', method: 'POST', url: '/api/v1/pt/subscriptions/run', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'pt subscription upsert update missing', method: 'POST', url: '/api/v1/pt/subscriptions/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', mediaTitle: 'x' }) },
  { name: 'pt subscription delete unknown', method: 'POST', url: '/api/v1/pt/subscriptions/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'pt subscription upsert dedup media id', method: 'POST', url: '/api/v1/pt/subscriptions/upsert', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ mediaId: 438631, mediaType: 'movie', mediaTitle: '沙丘 重绑', ruleId: 'pr_seed1', libraryId: 'libB', posterPath: '/p9.jpg' }) },
  { name: 'pt subscriptions list after dedup', method: 'GET', url: '/api/v1/pt/subscriptions', headers: { authorization: A }, normKeys: ['id'] },  { name: 'pt rules list initial', method: 'POST', url: '/api/v1/pt/rules/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'pt rules add', method: 'POST', url: '/api/v1/pt/rules/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '规则新增', enabled: false, priority: 30, quality: '4k', hdr: 'hdr10', resolutionOrder: ['4k'], audioLangs: ['ja'], minSeeders: 2, maxSizeBytes: 0, excludedKeywords: ['bad'] }), normKeys: ['id'], capture: { ptRuleNew: 'id' } },
  { name: 'pt rules list after add', method: 'POST', url: '/api/v1/pt/rules/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'pt rules update created', method: 'POST', url: '/api/v1/pt/rules/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:ptRuleNew}}', name: '规则改名', enabled: true, priority: 60 }) },
  { name: 'pt rules list after update', method: 'POST', url: '/api/v1/pt/rules/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'pt rules update unknown', method: 'POST', url: '/api/v1/pt/rules/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', name: 'x' }) },
  { name: 'pt rules delete created', method: 'POST', url: '/api/v1/pt/rules/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:ptRuleNew}}' }) },
  { name: 'pt rules delete seed', method: 'POST', url: '/api/v1/pt/rules/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'pr_seed1' }) },
  { name: 'pt rules list after delete', method: 'POST', url: '/api/v1/pt/rules/list', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'pt rules add missing name', method: 'POST', url: '/api/v1/pt/rules/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ priority: 1 }) },
  { name: 'pt downloads list', method: 'GET', url: '/api/v1/pt/downloads', headers: { authorization: A } },
  { name: 'pt downloads action unknown', method: 'POST', url: '/api/v1/pt/downloads/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope', action: 'pause' }) },
  { name: 'pt downloads submit duplicate candidate', method: 'POST', url: '/api/v1/pt/downloads/submit', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ candidateId: 777 }) },
  { name: 'pt downloads submit missing', method: 'POST', url: '/api/v1/pt/downloads/submit', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'pt downloads preview empty', method: 'POST', url: '/api/v1/pt/downloads/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({}) },
  { name: 'pt downloads preview blank keyword', method: 'POST', url: '/api/v1/pt/downloads/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ keyword: '   ', title: '  ' }) },
  { name: 'pt downloads preview keyword no sites result', method: 'POST', url: '/api/v1/pt/downloads/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ keyword: '测试片', year: '2024' }) },
  { name: 'pt search no credential', method: 'POST', url: '/api/v1/pt/search', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ title: '另一部片', originalTitle: 'Another' }) },
  { name: 'pt torrents action empty hashes schema', method: 'POST', url: '/api/v1/pt/torrents/action', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ hashes: [], action: 'pause' }) },
  { name: 'pt connection invalid port high', method: 'POST', url: '/api/v1/pt/connection', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ peerPort: 70000 }) },
  { name: 'pt connection invalid port low', method: 'POST', url: '/api/v1/pt/connection', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ peerPort: 80 }) },
  { name: 'pt favorites list', method: 'GET', url: '/api/v1/pt/favorites', headers: { authorization: A } },
  { name: 'pt favorites list downloading empty', method: 'GET', url: '/api/v1/pt/favorites?state=downloading', headers: { authorization: A } },
  { name: 'pt favorites list downloaded', method: 'GET', url: '/api/v1/pt/favorites?state=downloaded', headers: { authorization: A } },
  { name: 'pt favorites scan auto download off', method: 'POST', url: '/api/v1/pt/favorites/scan', headers: { authorization: A } },
  { name: 'pt settings set transmission', method: 'POST', url: '/api/v1/pt/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ url: ' http://127.0.0.1:19999/transmission/rpc ', username: 'u', password: 'p' }) },
  { name: 'pt webui unauthorized index', method: 'GET', url: '/transmission/web/', headers: {} },
  { name: 'pt webui unauthorized asset', method: 'GET', url: '/transmission/web/css/style.css', headers: {} },
  { name: 'pt webui root redirect', method: 'GET', url: '/transmission', headers: {}, checkHeaders: ['location'] },
  { name: 'pt webui web redirect', method: 'GET', url: '/transmission/web', headers: {}, checkHeaders: ['location'] },
  { name: 'pt webui rpc unauthorized', method: 'POST', url: '/transmission/rpc', headers: { 'content-type': JSON_CT }, body: JSON.stringify({ method: 'session-get' }) },
  { name: 'pt webui upload unauthorized', method: 'POST', url: '/transmission/upload', headers: { 'content-type': JSON_CT }, body: '{}' },  { name: 'pt site delete disabled', method: 'POST', url: '/api/v1/pt/sites/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'pts_disabled' }) },
  { name: 'pt site delete unknown', method: 'POST', url: '/api/v1/pt/sites/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'pt sites list final', method: 'GET', url: '/api/v1/pt/sites', headers: { authorization: A }, normKeys: ['id', 'lastTestAt'] },
  // ------------------------------------------------------------ blog（AI 新闻 + 本地 / 合集）
  { name: 'blog tts model status', method: 'GET', url: '/api/v1/blog/tts/model', headers: { authorization: A }, before: blogOfflineFixtures },
  { name: 'blog mt model status', method: 'GET', url: '/api/v1/blog/mt/model', headers: { authorization: A } },
  { name: 'blog voices list', method: 'GET', url: '/api/v1/blog/voices', headers: { authorization: A } },
  { name: 'blog settings get initial', method: 'GET', url: '/api/v1/blog/settings', headers: { authorization: A }, normKeys: ['ttsReason'] },
  { name: 'blog settings post invalid speed', method: 'POST', url: '/api/v1/blog/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ speed: 3 }) },
  { name: 'blog settings post update', method: 'POST', url: '/api/v1/blog/settings', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ speed: 1.25, planHour: 5, planMinute: 30 }), normKeys: ['ttsReason'] },
  { name: 'blog settings get updated', method: 'GET', url: '/api/v1/blog/settings', headers: { authorization: A }, normKeys: ['ttsReason'] },
  { name: 'blog status ep1', method: 'GET', url: '/api/v1/blog/status?id=ep-seed-1', headers: { authorization: A } },
  { name: 'blog status missing', method: 'GET', url: '/api/v1/blog/status?id=nope', headers: { authorization: A } },
  { name: 'blog status missing id validation', method: 'GET', url: '/api/v1/blog/status', headers: { authorization: A } },
  { name: 'blog episodes limit2', method: 'GET', url: '/api/v1/blog/episodes?limit=2', headers: { authorization: A } },
  { name: 'blog episodes default', method: 'GET', url: '/api/v1/blog/episodes', headers: { authorization: A } },
  { name: 'blog episodes limit invalid', method: 'GET', url: '/api/v1/blog/episodes?limit=0', headers: { authorization: A } },
  { name: 'blog script ep1', method: 'GET', url: '/api/v1/blog/script?id=ep-seed-1', headers: { authorization: A } },
  { name: 'blog script ep2 fallback headlines', method: 'GET', url: '/api/v1/blog/script?id=ep-seed-2', headers: { authorization: A } },
  { name: 'blog script missing', method: 'GET', url: '/api/v1/blog/script?id=nope', headers: { authorization: A } },
  { name: 'blog audio url ep1', method: 'GET', url: '/api/v1/blog/audio-url?id=ep-seed-1', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'blog audio url missing', method: 'GET', url: '/api/v1/blog/audio-url?id=nope', headers: { authorization: A } },
  { name: 'blog audio ep1', method: 'GET', url: '/api/v1/blog/audio?id=ep-seed-1', headers: { authorization: A } },
  { name: 'blog audio missing', method: 'GET', url: '/api/v1/blog/audio?id=nope', headers: { authorization: A } },
  { name: 'blog remove ep2', method: 'POST', url: '/api/v1/blog/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'ep-seed-2' }) },
  { name: 'blog status removed ep2', method: 'GET', url: '/api/v1/blog/status?id=ep-seed-2', headers: { authorization: A } },
  { name: 'blog remove empty body validation', method: 'POST', url: '/api/v1/blog/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog voices remove unknown', method: 'POST', url: '/api/v1/blog/voices/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'blog voices remove validation', method: 'POST', url: '/api/v1/blog/voices/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog voice upload empty data', method: 'POST', url: '/api/v1/blog/voices/upload', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x', data: '' }) },
  { name: 'blog voice upload bad base64', method: 'POST', url: '/api/v1/blog/voices/upload', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x', data: '!!!' }) },
  { name: 'blog voice upload validation', method: 'POST', url: '/api/v1/blog/voices/upload', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog preview audio unknown voice', method: 'GET', url: '/api/v1/blog/preview/audio?voice=unknown', headers: { authorization: A } },
  { name: 'blog preview audio missing voice validation', method: 'GET', url: '/api/v1/blog/preview/audio', headers: { authorization: A } },
  { name: 'blog news zero counts', method: 'GET', url: '/api/v1/blog/news', headers: { authorization: A } },
  { name: 'blog generate invalid speed validation', method: 'POST', url: '/api/v1/blog/generate', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ speed: 3 }) },
  { name: 'blog resynth validation', method: 'POST', url: '/api/v1/blog/resynth', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },

  // ------------------------------------------------------------ blog local
  { name: 'blog local sources list', method: 'GET', url: '/api/v1/blog/local/sources', headers: { authorization: A } },
  { name: 'blog local source add validation', method: 'POST', url: '/api/v1/blog/local/sources', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog local browse root', method: 'GET', url: '/api/v1/blog/local/browse?sourceId=bs_seed1', headers: { authorization: A }, normKeys: ['coverUrl'], capture: { rootPath: 'path', subPath: 'dirs.0.path', audioPath: 'audios.0.path' } },
  { name: 'blog local browse source missing', method: 'GET', url: '/api/v1/blog/local/browse?sourceId=missing', headers: { authorization: A } },
  { name: 'blog local browse outside source', method: 'GET', url: '/api/v1/blog/local/browse?sourceId=bs_seed1&path={{cap:rootPath}}/../other', headers: { authorization: A } },
  { name: 'blog local browse sub', method: 'GET', url: '/api/v1/blog/local/browse?sourceId=bs_seed1&path={{cap:subPath}}', headers: { authorization: A }, normKeys: ['coverUrl'], capture: { subAudioPath: 'audios.0.path' } },
  { name: 'blog local source add existing', method: 'POST', url: '/api/v1/blog/local/sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '{{cap:rootPath}}' }) },
  { name: 'blog local source add missing path', method: 'POST', url: '/api/v1/blog/local/sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '{{cap:rootPath}}/missing' }) },
  { name: 'blog local source add file not dir', method: 'POST', url: '/api/v1/blog/local/sources', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '{{cap:rootPath}}/01-intro.mp3' }) },
  { name: 'blog local progress', method: 'POST', url: '/api/v1/blog/local/progress', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '{{cap:audioPath}}', positionMs: 95000, durationMs: 100000 }) },
  { name: 'blog local progress invalid path', method: 'POST', url: '/api/v1/blog/local/progress', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '/no/such.mp3', positionMs: 1, durationMs: 2 }) },
  { name: 'blog local progress validation', method: 'POST', url: '/api/v1/blog/local/progress', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '/x.mp3', positionMs: -1, durationMs: 2 }) },
  { name: 'blog local audio url', method: 'GET', url: '/api/v1/blog/local/audio-url?path={{cap:audioPath}}', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'blog local audio url auto', method: 'GET', url: '/api/v1/blog/local/audio-url?path={{cap:audioPath}}&format=auto', headers: { authorization: A }, normKeys: ['url'] },
  { name: 'blog local cover image', method: 'GET', url: '/api/v1/blog/local/cover?path={{cap:audioPath}}', headers: { authorization: A }, checkHeaders: ['content-type', 'cache-control', 'accept-ranges'] },
  { name: 'blog local audio range', method: 'GET', url: '/api/v1/blog/local/audio?path={{cap:audioPath}}', headers: { authorization: A, range: 'bytes=0-3' }, checkHeaders: ['content-range', 'content-length', 'accept-ranges'] },
  { name: 'blog local audio url missing', method: 'GET', url: '/api/v1/blog/local/audio-url?path=/no/such.mp3', headers: { authorization: A } },
  { name: 'blog local audio missing', method: 'GET', url: '/api/v1/blog/local/audio?path=/no/such.mp3', headers: { authorization: A } },
  { name: 'blog local cover missing', method: 'GET', url: '/api/v1/blog/local/cover?path=/no/such.mp3', headers: { authorization: A } },
  { name: 'blog local cover validation', method: 'GET', url: '/api/v1/blog/local/cover', headers: { authorization: A } },
  { name: 'blog collections list', method: 'GET', url: '/api/v1/blog/collections', headers: { authorization: A }, normKeys: ['coverUrl'] },
  { name: 'blog collection create validation', method: 'POST', url: '/api/v1/blog/collections', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog collection create', method: 'POST', url: '/api/v1/blog/collections', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新合集', description: 'desc' }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { colId: 'id' } },
  { name: 'blog collection update', method: 'POST', url: '/api/v1/blog/collections/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', name: '改名合集' }), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'blog collection update missing', method: 'POST', url: '/api/v1/blog/collections/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'missing', name: 'x' }) },
  { name: 'blog collection items seeded', method: 'GET', url: '/api/v1/blog/collections/items?id=bc_seed1', headers: { authorization: A }, normKeys: ['coverUrl'] },
  { name: 'blog collection items missing', method: 'GET', url: '/api/v1/blog/collections/items?id=missing', headers: { authorization: A } },
  { name: 'blog collection items validation', method: 'GET', url: '/api/v1/blog/collections/items', headers: { authorization: A } },
  { name: 'blog collection add files and dir', method: 'POST', url: '/api/v1/blog/collections/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', paths: ['{{cap:audioPath}}', '{{cap:subPath}}'] }) },
  { name: 'blog collection items after add', method: 'GET', url: '/api/v1/blog/collections/items?id={{cap:colId}}', headers: { authorization: A }, normKeys: ['id', 'coverUrl', 'playedAt'], capture: { colItem0: 'items.0.id', colItem1: 'items.1.id', colItem2: 'items.2.id' } },
  { name: 'blog collection add duplicate skipped', method: 'POST', url: '/api/v1/blog/collections/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', paths: ['{{cap:audioPath}}'] }) },
  { name: 'blog collection add missing collection', method: 'POST', url: '/api/v1/blog/collections/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'missing', paths: ['{{cap:audioPath}}'] }) },
  { name: 'blog collection add validation', method: 'POST', url: '/api/v1/blog/collections/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', paths: [] }) },
  { name: 'blog collection remove item', method: 'POST', url: '/api/v1/blog/collections/remove-item', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', itemId: '{{cap:colItem1}}' }) },
  { name: 'blog collection reorder', method: 'POST', url: '/api/v1/blog/collections/reorder', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}', itemIds: ['{{cap:colItem2}}', '{{cap:colItem0}}'] }) },
  { name: 'blog collection items reordered', method: 'GET', url: '/api/v1/blog/collections/items?id={{cap:colId}}', headers: { authorization: A }, normKeys: ['id', 'coverUrl', 'playedAt'] },
  { name: 'blog collection remove', method: 'POST', url: '/api/v1/blog/collections/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:colId}}' }) },
  { name: 'blog collection items after remove', method: 'GET', url: '/api/v1/blog/collections/items?id={{cap:colId}}', headers: { authorization: A } },
  { name: 'blog collection remove validation', method: 'POST', url: '/api/v1/blog/collections/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'blog collection reorder validation', method: 'POST', url: '/api/v1/blog/collections/reorder', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x' }) },
  { name: 'blog local delete audio', method: 'POST', url: '/api/v1/blog/local/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['{{cap:audioPath}}'] }) },
  { name: 'blog local delete missing path', method: 'POST', url: '/api/v1/blog/local/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: ['/no/such.mp3'] }) },
  { name: 'blog local delete validation', method: 'POST', url: '/api/v1/blog/local/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paths: [] }) },
  { name: 'blog local browse after delete', method: 'GET', url: '/api/v1/blog/local/browse?sourceId=bs_seed1', headers: { authorization: A }, normKeys: ['coverUrl'] },
  { name: 'blog collection seeded items after delete', method: 'GET', url: '/api/v1/blog/collections/items?id=bc_seed1', headers: { authorization: A }, normKeys: ['coverUrl'] },
  { name: 'blog local source remove', method: 'POST', url: '/api/v1/blog/local/sources/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'bs_seed2' }) },
  { name: 'blog local sources list final', method: 'GET', url: '/api/v1/blog/local/sources', headers: { authorization: A } },
  { name: 'blog local source remove validation', method: 'POST', url: '/api/v1/blog/local/sources/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },

  // ------------------------------------------------------------ offline-download
  { name: 'offline quote validation', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'offline quote item missing', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'nope' }) },
  { name: 'offline quote original cached', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: 'original' }) },
  { name: 'offline quote 1080 high', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: '1080p_3m', codec: 'h265', qualityMode: 'high' }) },
  { name: 'offline quote 2160 saver clamps', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: '2160p_15m', codec: 'h264', qualityMode: 'saver' }) },
  { name: 'offline quote manual kbps clamps', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: '1080p_3m', videoKbps: 999999 }) },
  { name: 'offline quote bad preset validation', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: 'bad' }) },
  { name: 'offline quote source file missing still quotes', method: 'POST', url: '/api/v1/offline-downloads/quote', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_missing', preset: 'original' }) },
  { name: 'offline jobs list seeded', method: 'GET', url: '/api/v1/offline-downloads/jobs?itemId=voff_1&limit=3', headers: { authorization: A } },
  { name: 'offline jobs list limit invalid', method: 'GET', url: '/api/v1/offline-downloads/jobs?limit=0', headers: { authorization: A } },
  { name: 'offline job get orphan failed', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_orphan', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'offline job get orphan task error', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_orphan2', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'offline job get done', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_done', headers: { authorization: A } },
  { name: 'offline job get missing', method: 'GET', url: '/api/v1/offline-downloads/jobs/nojob', headers: { authorization: A } },
  { name: 'offline job cancel ready noop', method: 'POST', url: '/api/v1/offline-downloads/jobs/job_seed_done/cancel', headers: { authorization: A } },
  { name: 'offline job cancel missing', method: 'POST', url: '/api/v1/offline-downloads/jobs/nojob/cancel', headers: { authorization: A } },
  { name: 'offline job cancel running', method: 'POST', url: '/api/v1/offline-downloads/jobs/job_seed_tr/cancel', headers: { authorization: A } },
  { name: 'offline job get after cancel', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_tr', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'offline job release no artifact', method: 'POST', url: '/api/v1/offline-downloads/jobs/job_seed_tr/release', headers: { authorization: A } },
  { name: 'offline job artifact meta', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_done/artifact', headers: { authorization: A } },
  { name: 'offline job artifact not ready', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_canceled/artifact', headers: { authorization: A } },
  { name: 'offline job artifact missing file', method: 'GET', url: '/api/v1/offline-downloads/jobs/job_seed_lost/artifact', headers: { authorization: A } },
  { name: 'offline job artifact job missing', method: 'GET', url: '/api/v1/offline-downloads/jobs/nojob/artifact', headers: { authorization: A } },
  { name: 'offline storage usage', method: 'GET', url: '/api/v1/offline-downloads/storage', headers: { authorization: A }, normKeys: ['oldestDays'] },
  { name: 'offline artifact download missing row', method: 'GET', url: '/api/v1/offline-downloads/artifacts/art_missing', headers: { authorization: A } },
  { name: 'offline artifact download file missing', method: 'GET', url: '/api/v1/offline-downloads/artifacts/art_seed2', headers: { authorization: A } },
  { name: 'offline artifact download full', method: 'GET', url: '/api/v1/offline-downloads/artifacts/art_seed1', headers: { authorization: A }, checkHeaders: ['content-disposition', 'accept-ranges', 'cache-control', 'x-artifact-sha256'] },
  { name: 'offline artifact download range', method: 'GET', url: '/api/v1/offline-downloads/artifacts/art_seed1', headers: { authorization: A, range: 'bytes=0-9' }, checkHeaders: ['content-range', 'content-length'] },
  { name: 'offline artifact download range unsatisfiable', method: 'GET', url: '/api/v1/offline-downloads/artifacts/art_seed1', headers: { authorization: A, range: 'bytes=999-' } },
  { name: 'offline jobs create validation', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'offline jobs create missing preset validation', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1' }) },
  { name: 'offline jobs create idempotent hit', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: 'original', idempotencyKey: 'idem-1' }) },
  { name: 'offline jobs create cached ready', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: 'original' }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { cachedJobId: 'id' } },
  { name: 'offline jobs create cached replace', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_1', preset: 'original', operation: 'replace' }), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'offline jobs create source missing', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_missing', preset: 'original' }) },
  { name: 'offline jobs create source offline', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'voff_smb', preset: 'original' }) },
  { name: 'offline jobs create item missing', method: 'POST', url: '/api/v1/offline-downloads/jobs', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ itemId: 'nope', preset: 'original' }) },
  { name: 'offline job release cached first', method: 'POST', url: '/api/v1/offline-downloads/jobs/{{cap:cachedJobId}}/release', headers: { authorization: A } },
  { name: 'offline job release cached second', method: 'POST', url: '/api/v1/offline-downloads/jobs/{{cap:cachedJobId}}/release', headers: { authorization: A } },
  { name: 'offline artifact delete missing', method: 'DELETE', url: '/api/v1/offline-downloads/artifacts/nope', headers: { authorization: A } },
  { name: 'offline artifact delete in use', method: 'DELETE', url: '/api/v1/offline-downloads/artifacts/art_seed1', headers: { authorization: A } },
  { name: 'offline artifact delete free', method: 'DELETE', url: '/api/v1/offline-downloads/artifacts/art_seed3', headers: { authorization: A } },
  { name: 'offline cleanup validation', method: 'POST', url: '/api/v1/offline-downloads/storage/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ olderThanDays: -1 }) },
  { name: 'offline cleanup all conservative', method: 'POST', url: '/api/v1/offline-downloads/storage/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ olderThanDays: 0 }) },
  { name: 'offline cleanup all force', method: 'POST', url: '/api/v1/offline-downloads/storage/cleanup', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ olderThanDays: 0, force: true }) },

  // ---- photo 域核心（P4-T1）----
  { name: 'photo library create validation empty name', method: 'POST', url: '/api/v1/photo/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', path: 'newlib' }), before: photoFixtures },
  { name: 'photo library create path escapes root', method: 'POST', url: '/api/v1/photo/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '库', path: '../escape' }) },
  { name: 'photo library create path not found', method: 'POST', url: '/api/v1/photo/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '库', path: 'missing-dir' }) },
  { name: 'photo library create valid', method: 'POST', url: '/api/v1/photo/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新库', path: 'newlib' }), normKeys: ['id', 'createdAt', 'lastScanAt'], capture: { photoLibId: 'id' } },
  { name: 'photo library create duplicate 409', method: 'POST', url: '/api/v1/photo/libraries', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新库2', path: 'newlib' }) },
  { name: 'photo library list', method: 'GET', url: '/api/v1/photo/libraries', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'lastScanAt'] },
  { name: 'photo library update validation empty path', method: 'POST', url: '/api/v1/photo/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: '' }) },
  { name: 'photo library update valid', method: 'POST', url: '/api/v1/photo/libraries/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ path: 'newlib2' }), normKeys: ['id', 'createdAt', 'lastScanAt'] },
  { name: 'photo library remove captured', method: 'POST', url: '/api/v1/photo/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:photoLibId}}' }) },
  { name: 'photo library remove missing', method: 'POST', url: '/api/v1/photo/libraries/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'missing' }) },
  { name: 'photo fs roots', method: 'GET', url: '/api/v1/photo/fs/roots', headers: { authorization: A } },
  { name: 'photo fs list root', method: 'GET', url: '/api/v1/photo/fs/list', headers: { authorization: A } },
  { name: 'photo fs list not found', method: 'GET', url: '/api/v1/photo/fs/list?path=' + encodeURIComponent(path.join(tsFilesDir, 'nope')), headers: { authorization: A } },
  { name: 'photo fs list dir', method: 'GET', url: '/api/v1/photo/fs/list?path=' + encodeURIComponent(path.join(tsFilesDir, 'newlib')), headers: { authorization: A } },
  { name: 'photo timeline default', method: 'GET', url: '/api/v1/photo/timeline', headers: { authorization: A } },
  { name: 'photo timeline asc limit2', method: 'GET', url: '/api/v1/photo/timeline?order=asc&limit=2', headers: { authorization: A }, capture: { photoTimelineCursor: 'nextCursor' } },
  { name: 'photo timeline cursor next', method: 'GET', url: '/api/v1/photo/timeline?order=asc&limit=2&cursor={{cap:photoTimelineCursor}}', headers: { authorization: A } },
  { name: 'photo timeline favorite', method: 'GET', url: '/api/v1/photo/timeline?favorite=true', headers: { authorization: A } },
  { name: 'photo timeline folder', method: 'GET', url: '/api/v1/photo/timeline?folder=%2Fphotos%2Fsub%2F', headers: { authorization: A } },
  { name: 'photo timeline invalid cursor', method: 'GET', url: '/api/v1/photo/timeline?cursor=not-base64!', headers: { authorization: A } },
  { name: 'photo timeline limit validation', method: 'GET', url: '/api/v1/photo/timeline?limit=0', headers: { authorization: A } },
  { name: 'photo timeline wrong scope', method: 'GET', url: '/api/v1/photo/timeline', headers: { authorization: 'Bearer ' + tokTasksRead } },
  { name: 'photo favorite validation empty ids', method: 'POST', url: '/api/v1/photo/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [], favorite: true }) },
  { name: 'photo favorite set p3', method: 'POST', url: '/api/v1/photo/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['p3', 'p3', 'missing'], favorite: true }) },
  { name: 'photo timeline favorite after set', method: 'GET', url: '/api/v1/photo/timeline?favorite=true', headers: { authorization: A } },
  { name: 'photo favorite unset p3', method: 'POST', url: '/api/v1/photo/favorite', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['p3'], favorite: false }) },
  { name: 'photo item p1', method: 'GET', url: '/api/v1/photo/item?id=p1', headers: { authorization: A } },
  { name: 'photo item missing', method: 'GET', url: '/api/v1/photo/item?id=missing', headers: { authorization: A } },
  { name: 'photo exif p1', method: 'GET', url: '/api/v1/photo/exif?id=p1', headers: { authorization: A } },
  { name: 'photo exif missing', method: 'GET', url: '/api/v1/photo/exif?id=missing', headers: { authorization: A } },
  { name: 'photo search keyword', method: 'GET', url: '/api/v1/photo/search?q=c.png', headers: { authorization: A } },
  { name: 'photo search range', method: 'GET', url: '/api/v1/photo/search?from=1700000300&to=1700000400', headers: { authorization: A } },
  { name: 'photo search invalid cursor', method: 'GET', url: '/api/v1/photo/search?cursor=xyz', headers: { authorization: A } },
  { name: 'photo hybrid validation empty q', method: 'GET', url: '/api/v1/photo/search/hybrid?q=', headers: { authorization: A } },
  { name: 'photo stats', method: 'GET', url: '/api/v1/photo/stats', headers: { authorization: A } },
  { name: 'photo calendar 2023', method: 'GET', url: '/api/v1/photo/calendar?year=2023', headers: { authorization: A } },
  { name: 'photo year covers', method: 'GET', url: '/api/v1/photo/year-covers', headers: { authorization: A } },
  { name: 'photo folders photos', method: 'GET', url: '/api/v1/photo/folders?path=photos', headers: { authorization: A } },
  { name: 'photo folders root', method: 'GET', url: '/api/v1/photo/folders', headers: { authorization: A } },
  { name: 'photo folder roots', method: 'GET', url: '/api/v1/photo/folders/roots', headers: { authorization: A } },
  { name: 'photo ai models', method: 'GET', url: '/api/v1/photo/ai/models', headers: { authorization: A } },
  { name: 'photo albums list', method: 'GET', url: '/api/v1/photo/albums', headers: { authorization: A } },
  { name: 'photo album create validation empty name', method: 'POST', url: '/api/v1/photo/albums', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '' }) },
  { name: 'photo album create valid', method: 'POST', url: '/api/v1/photo/albums', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '新相册', itemIds: ['p1', 'p3', 'p1'], coverItemId: 'p3' }), normKeys: ['id', 'createdAt'], capture: { photoAlbumId: 'id' } },
  { name: 'photo albums list after create', method: 'GET', url: '/api/v1/photo/albums', headers: { authorization: A }, normKeys: ['id', 'createdAt'] },
  { name: 'photo album items seeded', method: 'GET', url: '/api/v1/photo/albums/items?albumId=palb1', headers: { authorization: A } },
  { name: 'photo album items invalid cursor', method: 'GET', url: '/api/v1/photo/albums/items?albumId=palb1&cursor=zzz', headers: { authorization: A } },
  { name: 'photo album items missing', method: 'GET', url: '/api/v1/photo/albums/items?albumId=missing', headers: { authorization: A } },
  { name: 'photo album update fields', method: 'POST', url: '/api/v1/photo/albums/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}', name: '改名相册', description: ' 新简介 ', sortOrder: 7, rules: [{ kind: 'date', from: 1700000000, to: 1700000350 }] }), normKeys: ['id', 'createdAt'] },
  { name: 'photo album update missing', method: 'POST', url: '/api/v1/photo/albums/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: 'missing', name: 'x' }) },
  { name: 'photo album reapply', method: 'POST', url: '/api/v1/photo/albums/reapply', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}' }), normKeys: ['id', 'createdAt'] },
  { name: 'photo album add member', method: 'POST', url: '/api/v1/photo/albums/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}', itemIds: ['p5'] }) },
  { name: 'photo album update cover not member', method: 'POST', url: '/api/v1/photo/albums/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}', coverItemId: 'p4' }) },
  { name: 'photo album remove member', method: 'POST', url: '/api/v1/photo/albums/remove', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}', itemIds: ['p5'] }) },
  { name: 'photo album delete', method: 'POST', url: '/api/v1/photo/albums/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}' }) },
  { name: 'photo album delete missing', method: 'POST', url: '/api/v1/photo/albums/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ albumId: '{{cap:photoAlbumId}}' }) },
  { name: 'photo smart rules list', method: 'GET', url: '/api/v1/photo/smart-rules', headers: { authorization: A } },
  { name: 'photo smart rule create validation empty name', method: 'POST', url: '/api/v1/photo/smart-rules', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '', conditions: { scene: '海滩' } }) },
  { name: 'photo smart rule create empty conditions', method: 'POST', url: '/api/v1/photo/smart-rules', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '空', conditions: {} }) },
  { name: 'photo smart rule create from>to', method: 'POST', url: '/api/v1/photo/smart-rules', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '坏时间', conditions: { from: 20, to: 10 } }) },
  { name: 'photo smart rule create valid', method: 'POST', url: '/api/v1/photo/smart-rules', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ name: '海滩', conditions: { scene: '海滩' } }), normKeys: ['id', 'createdAt', 'updatedAt'], capture: { photoRuleId: 'id' } },
  { name: 'photo smart rule items', method: 'GET', url: '/api/v1/photo/smart-rules/items?id={{cap:photoRuleId}}', headers: { authorization: A } },
  { name: 'photo smart rule items missing', method: 'GET', url: '/api/v1/photo/smart-rules/items?id=missing', headers: { authorization: A } },
  { name: 'photo smart rule update name', method: 'POST', url: '/api/v1/photo/smart-rules/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:photoRuleId}}', name: '海滩改名' }), normKeys: ['id', 'createdAt', 'updatedAt'] },
  { name: 'photo smart rule update missing', method: 'POST', url: '/api/v1/photo/smart-rules/update', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'missing', name: 'x' }) },
  { name: 'photo smart rule delete', method: 'POST', url: '/api/v1/photo/smart-rules/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:photoRuleId}}' }) },
  { name: 'photo smart rule delete missing', method: 'POST', url: '/api/v1/photo/smart-rules/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'missing' }) },
  { name: 'photo filter scene condition', method: 'POST', url: '/api/v1/photo/filter', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ conditions: { scene: '海滩' } }) },
  { name: 'photo filter empty conditions', method: 'POST', url: '/api/v1/photo/filter', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ conditions: {} }) },
  { name: 'photo filter keyword ocr', method: 'POST', url: '/api/v1/photo/filter', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ conditions: { scene: '海滩' }, q: '票号' }) },
  { name: 'photo filter keyword no match', method: 'POST', url: '/api/v1/photo/filter', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ conditions: { scene: '海滩' }, q: 'zzz' }) },
  { name: 'photo filter validation missing conditions', method: 'POST', url: '/api/v1/photo/filter', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'x' }) },
  { name: 'photo cleanup preview', method: 'POST', url: '/api/v1/photo/cleanup/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo cleanup preview no similar', method: 'POST', url: '/api/v1/photo/cleanup/preview', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ includeSimilar: false, limit: 2 }) },
  { name: 'photo cleanup apply', method: 'POST', url: '/api/v1/photo/cleanup/apply', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'similar', groups: [{ key: 'k1', keepId: 'p8', removeIds: ['p5'] }] }), normKeys: ['batchId'], capture: { photoCleanupBatch: 'batchId' } },
  { name: 'photo cleanup batches', method: 'GET', url: '/api/v1/photo/cleanup/batches', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'undoneAt'] },
  { name: 'photo cleanup undo', method: 'POST', url: '/api/v1/photo/cleanup/undo', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: '{{cap:photoCleanupBatch}}' }), normKeys: ['batchId'] },
  { name: 'photo cleanup undo missing', method: 'POST', url: '/api/v1/photo/cleanup/undo', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: 'missing' }) },
  { name: 'photo cleanup md5', method: 'POST', url: '/api/v1/photo/cleanup/md5', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 10 }) },
  // ---- photo AI / 语义（P4-T2）----
  { name: 'photo semantic parse beach', method: 'GET', url: '/api/v1/photo/semantic/parse?q=' + encodeURIComponent('海滩'), headers: { authorization: A } },
  { name: 'photo semantic parse pet filtered', method: 'GET', url: '/api/v1/photo/semantic/parse?q=' + encodeURIComponent('猫'), headers: { authorization: A } },
  { name: 'photo semantic parse unmatched', method: 'GET', url: '/api/v1/photo/semantic/parse?q=12345', headers: { authorization: A } },
  { name: 'photo semantic search ocr', method: 'GET', url: '/api/v1/photo/semantic/search?q=12345', headers: { authorization: A } },
  { name: 'photo semantic search beach', method: 'GET', url: '/api/v1/photo/semantic/search?q=' + encodeURIComponent('海滩'), headers: { authorization: A } },
  { name: 'photo semantic search pet filtered', method: 'GET', url: '/api/v1/photo/semantic/search?q=' + encodeURIComponent('猫'), headers: { authorization: A } },
  { name: 'photo hybrid search beach', method: 'GET', url: '/api/v1/photo/search/hybrid?q=' + encodeURIComponent('海滩'), headers: { authorization: A } },
  { name: 'photo hybrid search ocr', method: 'GET', url: '/api/v1/photo/search/hybrid?q=12345', headers: { authorization: A } },
  { name: 'photo ai analyze validation bad limit', method: 'POST', url: '/api/v1/photo/ai/analyze', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'photo ai analyze library batch', method: 'POST', url: '/api/v1/photo/ai/analyze', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_ai', limit: 10, force: false, ocr: true, activity: true }), before: photoAiFixtures },
  { name: 'photo ai analyze library batch again none', method: 'POST', url: '/api/v1/photo/ai/analyze', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_ai', limit: 10, ocr: true, activity: true }) },
  { name: 'photo scenes list beach', method: 'GET', url: '/api/v1/photo/scenes?label=' + encodeURIComponent('海滩'), headers: { authorization: A } },
  { name: 'photo scene tags list beach', method: 'GET', url: '/api/v1/photo/scene-tags?label=' + encodeURIComponent('海滩'), headers: { authorization: A } },
  { name: 'photo scene tags photo ai1', method: 'GET', url: '/api/v1/photo/scene-tags/photo?id=ai1', headers: { authorization: A } },
  { name: 'photo activities list swim', method: 'GET', url: '/api/v1/photo/activities?label=' + encodeURIComponent('游泳'), headers: { authorization: A } },
  { name: 'photo scene tags photo invalid empty', method: 'GET', url: '/api/v1/photo/scene-tags/photo?id=', headers: { authorization: A } },
  { name: 'photo scene tags list validation empty', method: 'GET', url: '/api/v1/photo/scene-tags?label=', headers: { authorization: A } },
  { name: 'photo semantic parse validation empty', method: 'GET', url: '/api/v1/photo/semantic/parse?q=', headers: { authorization: A } },
  { name: 'photo similar missing embedding', method: 'GET', url: '/api/v1/photo/similar?id=p2', headers: { authorization: A } },
  { name: 'photo ai ocr batch force', method: 'POST', url: '/api/v1/photo/ai/ocr', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_ai', limit: 10, force: true }) },
  { name: 'photo ai activities batch force', method: 'POST', url: '/api/v1/photo/ai/activities', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_ai', limit: 10, force: true }) },
  { name: 'photo activities list swim after direct batch', method: 'GET', url: '/api/v1/photo/activities?label=' + encodeURIComponent('游泳'), headers: { authorization: A } },
  { name: 'photo trash list', method: 'GET', url: '/api/v1/photo/trash', headers: { authorization: A } },
  { name: 'photo trash batches', method: 'GET', url: '/api/v1/photo/trash/batches', headers: { authorization: A } },
  { name: 'photo trash restore batch', method: 'POST', url: '/api/v1/photo/trash/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: 'db1' }) },
  { name: 'photo trash list after restore', method: 'GET', url: '/api/v1/photo/trash', headers: { authorization: A } },
  { name: 'photo trash restore validation empty', method: 'POST', url: '/api/v1/photo/trash/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }) },
  { name: 'photo delete validation empty ids', method: 'POST', url: '/api/v1/photo/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }) },
  { name: 'photo delete to trash', method: 'POST', url: '/api/v1/photo/delete', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['p4', 'p4'], toTrash: true }), normKeys: ['batchId'], capture: { photoDeleteBatch: 'batchId' } },
  { name: 'photo trash list after delete', method: 'GET', url: '/api/v1/photo/trash', headers: { authorization: A }, normKeys: ['deletedAt', 'batchId'] },
  { name: 'photo trash batches after delete', method: 'GET', url: '/api/v1/photo/trash/batches', headers: { authorization: A }, normKeys: ['batchId', 'createdAt', 'daysLeft'] },
  { name: 'photo trash empty batch', method: 'POST', url: '/api/v1/photo/trash/empty', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: '{{cap:photoDeleteBatch}}' }) },
  { name: 'photo trash batches after empty', method: 'GET', url: '/api/v1/photo/trash/batches', headers: { authorization: A } },
  { name: 'photo trash empty all', method: 'POST', url: '/api/v1/photo/trash/empty', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  // photo.ai.scan 任务：处理剩余全部待办（mock sidecar 返回确定性默认结果）
  { name: 'photo ai scan validation bad limit', method: 'POST', url: '/api/v1/photo/ai/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'photo ai scan task full', method: 'POST', url: '/api/v1/photo/ai/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 10, ocr: true, activity: true }), waitTask: true, normKeys: ['jobId'], capture: { aiScanJob: 'jobId' } },
  { name: 'photo scenes summary after task', method: 'GET', url: '/api/v1/photo/scenes/summary', headers: { authorization: A } },
  { name: 'photo activities summary after task', method: 'GET', url: '/api/v1/photo/activities/summary', headers: { authorization: A } },
  { name: 'photo scene tags summary after task', method: 'GET', url: '/api/v1/photo/scene-tags/summary', headers: { authorization: A } },
  { name: 'photo scenes list default after task', method: 'GET', url: '/api/v1/photo/scenes?label=' + encodeURIComponent('默认'), headers: { authorization: A } },
  { name: 'photo activities list swim after task', method: 'GET', url: '/api/v1/photo/activities?label=' + encodeURIComponent('游泳'), headers: { authorization: A } },
  { name: 'photo scene tags list default confident after task', method: 'GET', url: '/api/v1/photo/scene-tags?label=' + encodeURIComponent('默认') + '&onlyConfident=true', headers: { authorization: A } },
  { name: 'photo ai analyze all done remaining zero', method: 'POST', url: '/api/v1/photo/ai/analyze', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 10 }) },
  // ---- P4-T4a: AI 设置/运维 + 扫描策略 + 缩略图缓存 ----
  { name: 'photo ai config get', method: 'GET', url: '/api/v1/photo/ai/config', headers: { authorization: A } },
  { name: 'photo ai queue pause true', method: 'POST', url: '/api/v1/photo/ai/queue/pause', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paused: true }) },
  { name: 'photo ai config set fields', method: 'POST', url: '/api/v1/photo/ai/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ faceMinShowCount: 5, matchSim: 0.5, minVotes: 3, threads: 2, petEnabled: true, similarEnabled: true, faceEnabled: false, placeEnabled: false }) },
  { name: 'photo ai config get after set', method: 'GET', url: '/api/v1/photo/ai/config', headers: { authorization: A } },
  { name: 'photo ai config set validation bad', method: 'POST', url: '/api/v1/photo/ai/config', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ matchSim: 0.9 }) },
  { name: 'photo face tuning', method: 'POST', url: '/api/v1/photo/faces/tuning', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ matchSim: 0.6, minVotes: 4, threads: 5 }) },
  { name: 'photo face tuning validation missing', method: 'POST', url: '/api/v1/photo/faces/tuning', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo ai queue pause false', method: 'POST', url: '/api/v1/photo/ai/queue/pause', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paused: false }) },
  { name: 'photo ai queue pause true again', method: 'POST', url: '/api/v1/photo/ai/queue/pause', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ paused: true }) },
  { name: 'photo faces rescan missing', method: 'POST', url: '/api/v1/photo/faces/rescan-missing', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 10 }) },
  { name: 'photo faces merge similar dry run', method: 'POST', url: '/api/v1/photo/faces/merge-similar', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ dryRun: true }), before: faceMergeFixtures },
  { name: 'photo faces merge similar run', method: 'POST', url: '/api/v1/photo/faces/merge-similar', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rounds: 1 }) },
  { name: 'photo ai reset validation bad kind', method: 'POST', url: '/api/v1/photo/ai/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'bogus' }) },
  { name: 'photo ai reset ocr', method: 'POST', url: '/api/v1/photo/ai/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'ocr' }) },
  { name: 'photo ai reset place', method: 'POST', url: '/api/v1/photo/ai/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'place' }) },
  { name: 'photo ai reset activity', method: 'POST', url: '/api/v1/photo/ai/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'activity' }) },
  { name: 'photo ai reset similar', method: 'POST', url: '/api/v1/photo/ai/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ kind: 'similar' }) },
  { name: 'photo faces purge low score', method: 'POST', url: '/api/v1/photo/faces/purge', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}', before: faceLowScoreFixture },
  { name: 'photo faces reset all', method: 'POST', url: '/api/v1/photo/faces/reset', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo scan policy get', method: 'GET', url: '/api/v1/photo/scan-policy', headers: { authorization: PHOTO_R } },
  { name: 'photo scan policy set', method: 'POST', url: '/api/v1/photo/scan-policy', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ autoWatch: false, verifyHours: 24, skipHidden: false }) },
  { name: 'photo scan policy get after set', method: 'GET', url: '/api/v1/photo/scan-policy', headers: { authorization: PHOTO_R } },
  { name: 'photo scan policy partial', method: 'POST', url: '/api/v1/photo/scan-policy', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ verifyHours: 0 }) },
  { name: 'photo scan policy validation bad', method: 'POST', url: '/api/v1/photo/scan-policy', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ verifyHours: 999 }) },
  { name: 'photo thumbs cache get admin', method: 'GET', url: '/api/v1/photo/thumbs/cache', headers: { authorization: A } },
  { name: 'photo thumbs cache get non admin', method: 'GET', url: '/api/v1/photo/thumbs/cache', headers: { authorization: PHOTO_R } },
  { name: 'photo thumbs cache set non admin 403', method: 'POST', url: '/api/v1/photo/thumbs/cache', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ concurrency: 4 }) },
  { name: 'photo thumbs cache set relative 400', method: 'POST', url: '/api/v1/photo/thumbs/cache', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ dir: 'relative/path' }) },
  { name: 'photo thumbs cache set admin', method: 'POST', url: '/api/v1/photo/thumbs/cache', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ concurrency: 4, maxBytes: 1048576 }) },
  { name: 'photo thumbs cache clear non admin 403', method: 'POST', url: '/api/v1/photo/thumbs/cache/clear', headers: { authorization: PHOTO_W } },
  { name: 'photo thumbs cache clear admin', method: 'POST', url: '/api/v1/photo/thumbs/cache/clear', headers: { authorization: A } },
  { name: 'photo thumbs cache get after clear', method: 'GET', url: '/api/v1/photo/thumbs/cache', headers: { authorization: A } },
  // ---- P4-T4b: 手机相册备份 / 内容去重 ----
  { name: 'photo backup status empty', method: 'GET', url: '/api/v1/photo/backup/status', headers: { authorization: A } },
  { name: 'photo backup check_content validation empty', method: 'POST', url: '/api/v1/photo/backup/check_content', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ items: [] }) },
  {
    name: 'photo backup check_content first',
    method: 'POST',
    url: '/api/v1/photo/backup/check_content',
    headers: { authorization: A, 'content-type': JSON_CT },
    body: JSON.stringify({ items: [{ size: BACKUP_CONTENT.length, md5: BACKUP_MD5 }, { size: 888, md5: DEAD_X_MD5 }, { size: 777, md5: BACKUP_ANY_MD5 }, { size: 999, md5: null }] }),
    before: photoBackupFixtures,
  },
  {
    name: 'photo backup check_content second',
    method: 'POST',
    url: '/api/v1/photo/backup/check_content',
    headers: { authorization: A, 'content-type': JSON_CT },
    body: JSON.stringify({ items: [{ size: BACKUP_CONTENT.length, md5: BACKUP_MD5 }, { size: 888, md5: DEAD_X_MD5 }, { size: 777, md5: BACKUP_ANY_MD5 }, { size: 999, md5: null }] }),
  },
  { name: 'photo backup check validation empty', method: 'POST', url: '/api/v1/photo/backup/check', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ files: [] }) },
  {
    name: 'photo backup check legacy',
    method: 'POST',
    url: '/api/v1/photo/backup/check',
    headers: { authorization: A, 'content-type': JSON_CT },
    body: JSON.stringify({
      files: [
        { name: 'a.jpg', size: BACKUP_CONTENT.length, md5: BACKUP_MD5 },
        { name: 'a.jpg', size: BACKUP_CONTENT.length },
        { name: 'b.jpg', size: 5, md5: 'c'.repeat(32) },
        { name: 'x.jpg', size: 7 },
      ],
    }),
  },
  { name: 'photo backup commit validation', method: 'POST', url: '/api/v1/photo/backup/commit', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ total: 1 }) },
  {
    name: 'photo backup commit',
    method: 'POST',
    url: '/api/v1/photo/backup/commit',
    headers: { authorization: A, 'content-type': JSON_CT },
    body: JSON.stringify({ source: 'mobile-test', total: 2, uploaded: 1, skipped: 1, bytes: 123 }),
    normKeys: ['id', 'createdAt', 'finishedAt'],
  },
  { name: 'photo backup status after commit', method: 'GET', url: '/api/v1/photo/backup/status', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'finishedAt'] },
  { name: 'photo scan missing library', method: 'POST', url: '/api/v1/photo/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'missing' }) },
  { name: 'photo scan library', method: 'POST', url: '/api/v1/photo/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_scan' }) },
  { name: 'photo scan library again skipped', method: 'POST', url: '/api/v1/photo/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_scan' }) },
  { name: 'photo scan library force updated', method: 'POST', url: '/api/v1/photo/scan', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_scan', force: true }) },
  { name: 'photo timeline scanned library', method: 'GET', url: '/api/v1/photo/timeline?libraryId=plib_scan', headers: { authorization: A } },
  { name: 'photo scan task validation', method: 'POST', url: '/api/v1/photo/scan/task', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'photo scan task enqueue', method: 'POST', url: '/api/v1/photo/scan/task', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ libraryId: 'plib_scan' }), normKeys: ['taskId'] },
  { name: 'photo phash status', method: 'GET', url: '/api/v1/photo/cleanup/phash/status', headers: { authorization: A } },
  // ---- P4-T4c: 外部描述交接 / 标签备份 ----
  { name: 'photo captions inbox empty', method: 'GET', url: '/api/v1/photo/captions/inbox', headers: { authorization: A } },
  { name: 'photo ai-info missing id', method: 'GET', url: '/api/v1/photo/ai-info', headers: { authorization: A } },
  { name: 'photo ai-info unknown', method: 'GET', url: '/api/v1/photo/ai-info?id=nope', headers: { authorization: A } },
  { name: 'photo captions export', method: 'POST', url: '/api/v1/photo/captions/export', headers: { authorization: A }, before: captionsFixtures, normKeys: ['rows', 'noMd5'] },
  { name: 'photo captions inbox after fixture', method: 'GET', url: '/api/v1/photo/captions/inbox', headers: { authorization: A } },
  { name: 'photo ai-info before import', method: 'GET', url: '/api/v1/photo/ai-info?id=cap1', headers: { authorization: A } },
  { name: 'photo ai-info not owned', method: 'GET', url: '/api/v1/photo/ai-info?id=cap1', headers: { authorization: PHOTO_R } },
  {
    name: 'photo captions import first',
    method: 'POST',
    url: '/api/v1/photo/captions/import',
    headers: { authorization: A },
    normKeys: ['backupBatch'],
    capture: { capBatch: 'labels.backupBatch' },
  },
  { name: 'photo ai-info cap1 after import', method: 'GET', url: '/api/v1/photo/ai-info?id=cap1', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'photo ai-info cap2 after import', method: 'GET', url: '/api/v1/photo/ai-info?id=cap2', headers: { authorization: A }, normKeys: ['updatedAt'] },
  { name: 'photo labels backups admin', method: 'GET', url: '/api/v1/photo/labels/backups?limit=5', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'restoredAt'] },
  { name: 'photo labels backups non-admin', method: 'GET', url: '/api/v1/photo/labels/backups', headers: { authorization: PHOTO_R } },
  { name: 'photo labels restore validation', method: 'POST', url: '/api/v1/photo/labels/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo labels restore missing', method: 'POST', url: '/api/v1/photo/labels/restore', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: 'nope' }) },
  { name: 'photo labels restore forbidden', method: 'POST', url: '/api/v1/photo/labels/restore', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ batchId: '{{cap:capBatch}}' }) },
  {
    name: 'photo labels restore admin',
    method: 'POST',
    url: '/api/v1/photo/labels/restore',
    headers: { authorization: A, 'content-type': JSON_CT },
    body: JSON.stringify({ batchId: '{{cap:capBatch}}' }),
  },
  { name: 'photo labels backups after restore', method: 'GET', url: '/api/v1/photo/labels/backups?limit=5', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'restoredAt'] },
  { name: 'photo labels unlock admin', method: 'POST', url: '/api/v1/photo/labels/unlock', headers: { authorization: A } },
  { name: 'photo labels backups after unlock', method: 'GET', url: '/api/v1/photo/labels/backups?limit=5', headers: { authorization: A }, normKeys: ['id', 'createdAt', 'restoredAt'] },
  // ---- P4-T4d: 相册网页上传 / 动态照片视频流 ----
  {
    name: 'photo upload missing library',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=nope&fileName=a.jpg',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'x',
    before: uploadLiveFixtures,
  },
  {
    name: 'photo upload unsupported type',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=plib_up&dir=2026-12&fileName=bad.txt',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'x',
  },
  {
    name: 'photo upload invalid dir',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=plib_up&dir=..%2Fx&fileName=a.jpg',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'x',
  },
  {
    name: 'photo upload ok',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=plib_up&dir=2026-12&fileName=a.jpg',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'fakejpeg-data',
  },
  {
    name: 'photo upload unique name',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=plib_up&dir=2026-12&fileName=a.jpg',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'fakejpeg-data',
  },
  {
    name: 'photo upload missing fileName',
    method: 'POST',
    url: '/api/v1/photo/upload?libraryId=plib_up&dir=2026-12',
    headers: { authorization: A, 'content-type': 'application/x-colanas-upload' },
    body: 'x',
  },
  { name: 'photo live missing id', method: 'GET', url: '/api/v1/photo/live', headers: { authorization: A } },
  { name: 'photo live not found', method: 'GET', url: '/api/v1/photo/live?id=nope', headers: { authorization: A } },
  { name: 'photo live not live', method: 'GET', url: '/api/v1/photo/live?id=p1', headers: { authorization: A } },
  { name: 'photo live not owned', method: 'GET', url: '/api/v1/photo/live?id=lv_motion', headers: { authorization: PHOTO_R } },
  {
    name: 'photo live motion full',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_motion',
    headers: { authorization: A },
    checkHeaders: ['content-type', 'content-length', 'content-disposition', 'cache-control', 'accept-ranges', 'etag', 'last-modified'],
  },
  {
    name: 'photo live motion offset',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_offset',
    headers: { authorization: A },
    checkHeaders: ['content-type', 'content-length', 'etag'],
  },
  {
    name: 'photo live apple range',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_apple',
    headers: { authorization: A, range: 'bytes=0-9' },
    checkHeaders: ['content-type', 'content-length', 'content-range', 'content-disposition', 'accept-ranges'],
  },
  {
    name: 'photo live apple suffix',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_apple',
    headers: { authorization: A, range: 'bytes=-4' },
    checkHeaders: ['content-type', 'content-length', 'content-range'],
  },
  {
    name: 'photo live 304',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_motion',
    headers: { authorization: A, 'if-none-match': '*' },
    checkHeaders: ['etag', 'last-modified', 'accept-ranges', 'cache-control'],
  },
  {
    name: 'photo live 416',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_motion',
    headers: { authorization: A, range: 'bytes=200-300' },
    checkHeaders: ['content-range'],
  },
  {
    name: 'photo live badsize',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_badsize',
    headers: { authorization: A },
  },
  {
    name: 'photo live if-range mismatch',
    method: 'GET',
    url: '/api/v1/photo/live?id=lv_motion',
    headers: { authorization: A, range: 'bytes=0-9', 'if-range': '"nope"' },
    checkHeaders: ['content-length', 'content-type'],
  },
  // ---- P4-T4e: GPS 补全 / 视觉候选 / 底图瓦片 ----
  { name: 'photo geo missing first page', method: 'GET', url: '/api/v1/photo/geo/missing?limit=1', headers: { authorization: PHOTO_R }, before: geoFixtures },
  { name: 'photo geo missing second page', method: 'GET', url: '/api/v1/photo/geo/missing?limit=1&cursor=1', headers: { authorization: PHOTO_R } },
  { name: 'photo geo missing validation limit', method: 'GET', url: '/api/v1/photo/geo/missing?limit=0', headers: { authorization: PHOTO_R } },
  {
    name: 'photo geo set validation lat',
    method: 'POST',
    url: '/api/v1/photo/geo/set',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ ids: ['geo1'], latitude: 100, longitude: 1 }),
  },
  {
    name: 'photo geo set validation empty ids',
    method: 'POST',
    url: '/api/v1/photo/geo/set',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ ids: [], latitude: 1, longitude: 1 }),
  },
  {
    name: 'photo geo set ok',
    method: 'POST',
    url: '/api/v1/photo/geo/set',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ ids: ['geo1', 'missing'], latitude: 39.9042, longitude: 116.4074 }),
  },
  { name: 'photo geo missing after set', method: 'GET', url: '/api/v1/photo/geo/missing?limit=10', headers: { authorization: PHOTO_R } },
  { name: 'photo geo references', method: 'GET', url: '/api/v1/photo/geo/references?limit=5', headers: { authorization: PHOTO_R } },
  { name: 'photo geo vision status initial', method: 'GET', url: '/api/v1/photo/geo/vision/status', headers: { authorization: PHOTO_R } },
  { name: 'photo geo vision candidates', method: 'GET', url: '/api/v1/photo/geo/vision/candidates?limit=10', headers: { authorization: PHOTO_R } },
  { name: 'photo geo vision scan start', method: 'POST', url: '/api/v1/photo/geo/vision/scan', headers: { authorization: PHOTO_W } },
  {
    name: 'photo geo vision apply unknown',
    method: 'POST',
    url: '/api/v1/photo/geo/vision/apply',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ id: 'nope' }),
  },
  {
    name: 'photo geo vision apply gc1',
    method: 'POST',
    url: '/api/v1/photo/geo/vision/apply',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ id: 'gc1' }),
  },
  { name: 'photo geo vision candidates after apply', method: 'GET', url: '/api/v1/photo/geo/vision/candidates', headers: { authorization: PHOTO_R } },
  {
    name: 'photo geo vision reject gc2',
    method: 'POST',
    url: '/api/v1/photo/geo/vision/reject',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ id: 'gc2' }),
  },
  {
    name: 'photo geo vision reject unknown',
    method: 'POST',
    url: '/api/v1/photo/geo/vision/reject',
    headers: { authorization: PHOTO_W, 'content-type': JSON_CT },
    body: JSON.stringify({ id: 'nope' }),
  },
  { name: 'photo geo vision candidates empty', method: 'GET', url: '/api/v1/photo/geo/vision/candidates', headers: { authorization: PHOTO_R } },
  { name: 'photo map bounds', method: 'GET', url: '/api/v1/photo/map/bounds?minLat=39.8&minLng=116.3&maxLat=40.0&maxLng=116.5&limit=50&libraryId=plib_geo', headers: { authorization: PHOTO_R } },
  { name: 'photo map bounds validation', method: 'GET', url: '/api/v1/photo/map/bounds?minLat=39.8&minLng=116.3&maxLat=40.0', headers: { authorization: PHOTO_R } },
  { name: 'photo map journey', method: 'GET', url: '/api/v1/photo/map/journey?libraryId=plib_geo&gapHours=1&maxPoints=10', headers: { authorization: PHOTO_R } },
  { name: 'photo map journey range', method: 'GET', url: '/api/v1/photo/map/journey?libraryId=plib_geo&from=1700000950&to=1700001050', headers: { authorization: PHOTO_R } },
  { name: 'photo map journey validation', method: 'GET', url: '/api/v1/photo/map/journey?gapHours=0', headers: { authorization: PHOTO_R } },
  { name: 'photo map cells first', method: 'GET', url: '/api/v1/photo/map/cells?keys=wx4g0&precision=5&limit=1', headers: { authorization: PHOTO_R }, capture: { mapCellsCur: 'nextCursor' } },
  { name: 'photo map cells second', method: 'GET', url: '/api/v1/photo/map/cells?keys=wx4g0&precision=5&limit=1&cursor={{cap:mapCellsCur}}', headers: { authorization: PHOTO_R } },
  { name: 'photo map cells invalid cursor', method: 'GET', url: '/api/v1/photo/map/cells?keys=wx4g0&precision=5&cursor=bad', headers: { authorization: PHOTO_R } },
  { name: 'photo map cells validation', method: 'GET', url: '/api/v1/photo/map/cells?precision=5', headers: { authorization: PHOTO_R } },
  { name: 'photo map place china', method: 'GET', url: '/api/v1/photo/map/place?geohash=wx4g0&lat=39.9042&lng=116.4074&locale=zh-CN', headers: { authorization: PHOTO_R } },
  { name: 'photo map place hash only', method: 'GET', url: '/api/v1/photo/map/place?geohash=wx4g0', headers: { authorization: PHOTO_R } },
  { name: 'photo map tile-servers list', method: 'GET', url: '/api/v1/photo/map/tile-servers', headers: { authorization: A } },
  { name: 'photo map tile-server set validation', method: 'POST', url: '/api/v1/photo/map/tile-servers/current', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'photo map tile-server set builtin', method: 'POST', url: '/api/v1/photo/map/tile-servers/current', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'esri' }) },
  { name: 'photo map tile-servers list after builtin', method: 'GET', url: '/api/v1/photo/map/tile-servers', headers: { authorization: A } },
  { name: 'photo map tile-server set custom', method: 'POST', url: '/api/v1/photo/map/tile-servers/current', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'my-tiles', name: '我的底图', url: 'https://example.test/{z}/{x}/{y}.png', coordinate: 'WGS-84', maxLevel: 20 }) },
  { name: 'photo map tile-servers list after custom', method: 'GET', url: '/api/v1/photo/map/tile-servers', headers: { authorization: A } },
  { name: 'photo map tile-server set maxLevel validation', method: 'POST', url: '/api/v1/photo/map/tile-servers/current', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'x', url: 'https://x/{z}', maxLevel: 0 }) },
  // ---- P4-T4g: 检索联想 / 人物关系 / 回收站操作 / 操作日志 / 人脸重扫预览 / 单张重识别 ----
  { name: 'photo search suggest hot', method: 'POST', url: '/api/v1/photo/search/suggest', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: '{}', before: retrievalFixtures },
  { name: 'photo search suggest scene', method: 'POST', url: '/api/v1/photo/search/suggest', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ q: '海滩', limit: '2' }) },
  { name: 'photo search suggest ocr fts', method: 'POST', url: '/api/v1/photo/search/suggest', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'ZZZ', limit: '5' }) },
  { name: 'photo search suggest validation', method: 'POST', url: '/api/v1/photo/search/suggest', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ q: 'x'.repeat(129) }) },
  { name: 'photo faces relations first', method: 'GET', url: '/api/v1/photo/faces/relations?limit=10&offset=0', headers: { authorization: PHOTO_R } },
  { name: 'photo faces relations offset', method: 'GET', url: '/api/v1/photo/faces/relations?limit=1&offset=1', headers: { authorization: PHOTO_R } },
  // ---- P4-T4: 记忆 10 路由 ----
  { name: 'photo memories day frames', method: 'GET', url: '/api/v1/photo/memories/day-frames?days=60&locale=zh-CN', headers: { authorization: MEM_R }, before: memFixtures, normKeys: ['today'] },
  { name: 'photo memories day frames bad param', method: 'GET', url: '/api/v1/photo/memories/day-frames?days=0', headers: { authorization: MEM_R } },
  { name: 'photo memories chapters', method: 'GET', url: '/api/v1/photo/memories/chapters?year=2023&locale=zh-CN', headers: { authorization: MEM_R } },
  { name: 'photo memories chapters default year', method: 'GET', url: '/api/v1/photo/memories/chapters?locale=zh-CN', headers: { authorization: MEM_R } },
  { name: 'photo memories chapters validation', method: 'GET', url: '/api/v1/photo/memories/chapters?year=1800', headers: { authorization: MEM_R } },
  { name: 'photo memories tickets', method: 'GET', url: '/api/v1/photo/memories/tickets?limit=50', headers: { authorization: MEM_R } },
  { name: 'photo memories tickets degraded', method: 'GET', url: '/api/v1/photo/memories/tickets', headers: { authorization: MEMD_R } },
  { name: 'photo memories year report', method: 'GET', url: '/api/v1/photo/memories/year-report?year=2023&locale=zh-CN', headers: { authorization: MEM_R } },
  { name: 'photo memories year report empty', method: 'GET', url: '/api/v1/photo/memories/year-report?year=2019', headers: { authorization: MEM_R } },
  { name: 'photo memories list default', method: 'GET', url: '/api/v1/photo/memories', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories list min2', method: 'GET', url: '/api/v1/photo/memories?minPhotos=2&limit=5', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories list min2 offset', method: 'GET', url: '/api/v1/photo/memories?minPhotos=2&limit=2&offset=1', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories save', method: 'POST', url: '/api/v1/photo/memories/save', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: MEM_DAY_B_BODY },
  { name: 'photo memories save bad body', method: 'POST', url: '/api/v1/photo/memories/save', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ date: '2026' }) },
  { name: 'photo memories list after save', method: 'GET', url: '/api/v1/photo/memories?minPhotos=2&limit=10', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories ignore', method: 'POST', url: '/api/v1/photo/memories/ignore', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ date: MEM_D_A }) },
  { name: 'photo memories list after ignore', method: 'GET', url: '/api/v1/photo/memories?minPhotos=2&limit=10', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories restore', method: 'POST', url: '/api/v1/photo/memories/restore', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ date: MEM_D_A }) },
  { name: 'photo memories remove', method: 'POST', url: '/api/v1/photo/memories/remove', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ date: MEM_D_B }) },
  { name: 'photo memories save many', method: 'POST', url: '/api/v1/photo/memories/save-many', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ dates: [MEM_D_A, MEM_D_C, 'bad', MEM_D_D] }) },
  { name: 'photo memories save many empty', method: 'POST', url: '/api/v1/photo/memories/save-many', headers: { authorization: MEM_W, 'content-type': JSON_CT }, body: JSON.stringify({ dates: ['x'] }) },
  { name: 'photo memories list final', method: 'GET', url: '/api/v1/photo/memories?minPhotos=2&limit=10', headers: { authorization: MEM_R }, normKeys: ['updatedAt'] },
  { name: 'photo memories day frames after marks', method: 'GET', url: '/api/v1/photo/memories/day-frames?days=60&locale=en-US', headers: { authorization: MEM_R }, normKeys: ['today'] },
  { name: 'photo home summary', method: 'GET', url: '/api/v1/photo/home/summary', headers: { authorization: PHOTO_R } },
  { name: 'photo on this day', method: 'GET', url: '/api/v1/photo/on-this-day?month=11&day=15&perYear=2', headers: { authorization: PHOTO_R } },
  { name: 'photo on this day validation', method: 'GET', url: '/api/v1/photo/on-this-day?month=13', headers: { authorization: PHOTO_R } },
  { name: 'photo time contrast', method: 'GET', url: '/api/v1/photo/time-contrast?month=11&day=15', headers: { authorization: PHOTO_R } },
  { name: 'photo ai model api get', method: 'GET', url: '/api/v1/photo/ai/model-api', headers: { authorization: PHOTO_R } },
  { name: 'photo ai model api set forbidden', method: 'POST', url: '/api/v1/photo/ai/model-api', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo ai model api set empty', method: 'POST', url: '/api/v1/photo/ai/model-api', headers: { authorization: A, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo ai model api set validation', method: 'POST', url: '/api/v1/photo/ai/model-api', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ baseUrl: 'x'.repeat(301) }) },
  { name: 'photo ai model api test validation', method: 'POST', url: '/api/v1/photo/ai/model-api/test', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ apiKey: 'x'.repeat(401) }) },
  { name: 'photo ai ask count', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '一共拍了多少张' }) },
  { name: 'photo ai ask scenes', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '最常拍什么场景' }) },
  { name: 'photo ai ask places', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '去过哪些地方' }) },
  { name: 'photo ai ask year', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '哪一年拍得最多' }) },
  { name: 'photo ai ask fallback', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '你好' }) },
  { name: 'photo ai ask validation', method: 'POST', url: '/api/v1/photo/ai/ask', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ question: '' }) },
  { name: 'photo search hot default', method: 'POST', url: '/api/v1/photo/search/hot', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo search hot limit', method: 'POST', url: '/api/v1/photo/search/hot', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 2 }) },
  { name: 'photo search hot validation', method: 'POST', url: '/api/v1/photo/search/hot', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 0 }) },
  { name: 'photo growth persons', method: 'GET', url: '/api/v1/photo/growth/persons?limit=20', headers: { authorization: GROW_R }, before: growthFixtures },
  { name: 'photo growth items', method: 'GET', url: '/api/v1/photo/growth/items?person=pg', headers: { authorization: GROW_R } },
  { name: 'photo growth items missing person', method: 'GET', url: '/api/v1/photo/growth/items', headers: { authorization: GROW_R } },
  { name: 'photo growth items invalid cursor', method: 'GET', url: '/api/v1/photo/growth/items?person=pg&cursor=bad', headers: { authorization: GROW_R } },
  { name: 'photo growth stage photos', method: 'GET', url: '/api/v1/photo/growth/stage/photos?stageId=gs1&limit=2', headers: { authorization: GROW_R } },
  { name: 'photo growth stage photos missing', method: 'GET', url: '/api/v1/photo/growth/stage/photos?stageId=nope', headers: { authorization: GROW_R } },
  { name: 'photo growth stage photos batch', method: 'GET', url: '/api/v1/photo/growth/stage/photos/batch?stageIds=gs1&limit=5', headers: { authorization: GROW_R } },
  { name: 'photo growth stage photos batch missing ids', method: 'GET', url: '/api/v1/photo/growth/stage/photos/batch', headers: { authorization: GROW_R } },
  { name: 'photo growth stage candidates', method: 'GET', url: '/api/v1/photo/growth/stage/candidates?stageId=gs1', headers: { authorization: GROW_R } },
  { name: 'photo growth stage candidates missing', method: 'GET', url: '/api/v1/photo/growth/stage/candidates?stageId=nope', headers: { authorization: GROW_R } },
  { name: 'photo growth stage repin', method: 'POST', url: '/api/v1/photo/growth/stage/repin', headers: { authorization: GROW_W, 'content-type': JSON_CT }, body: JSON.stringify({ stageId: 'gs1', assetId: 'gr2' }) },
  { name: 'photo growth stage repin missing asset', method: 'POST', url: '/api/v1/photo/growth/stage/repin', headers: { authorization: GROW_W, 'content-type': JSON_CT }, body: JSON.stringify({ stageId: 'gs1', assetId: 'nope' }) },
  { name: 'photo growth rebuild', method: 'POST', url: '/api/v1/photo/growth/rebuild', headers: { authorization: GROW_W, 'content-type': JSON_CT }, body: JSON.stringify({ person: 'pg' }) },
  { name: 'photo growth rebuild missing person', method: 'POST', url: '/api/v1/photo/growth/rebuild', headers: { authorization: GROW_W, 'content-type': JSON_CT }, body: JSON.stringify({ person: '' }) },
  { name: 'photo growth items after rebuild', method: 'GET', url: '/api/v1/photo/growth/items?person=pg', headers: { authorization: GROW_R }, normKeys: ['id'] },
  { name: 'photo trash preview', method: 'POST', url: '/api/v1/photo/trash/preview', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['ret1', 'missing'] }) },
  { name: 'photo trash preview validation empty', method: 'POST', url: '/api/v1/photo/trash/preview', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }) },
  { name: 'photo trash apply', method: 'POST', url: '/api/v1/photo/trash/apply', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['ret1', 'ret1'] }), normKeys: ['operationId'], capture: { retOpId: 'operationId' } },
  { name: 'photo operation recent after apply', method: 'GET', url: '/api/v1/photo/operation/recent?limit=5', headers: { authorization: PHOTO_R }, normKeys: ['id', 'createdAt', 'undoneAt'] },
  { name: 'photo operation undo', method: 'POST', url: '/api/v1/photo/operation/undo', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:retOpId}}' }) },
  { name: 'photo operation undo again', method: 'POST', url: '/api/v1/photo/operation/undo', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ id: '{{cap:retOpId}}' }) },
  { name: 'photo operation undo missing', method: 'POST', url: '/api/v1/photo/operation/undo', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ id: 'nope' }) },
  { name: 'photo operation recent after undo', method: 'GET', url: '/api/v1/photo/operation/recent?limit=5', headers: { authorization: PHOTO_R }, normKeys: ['id', 'createdAt', 'undoneAt'] },
  { name: 'photo trash preview after undo', method: 'POST', url: '/api/v1/photo/trash/preview', headers: { authorization: PHOTO_R, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['ret1'] }) },
  { name: 'photo faces rescan preview', method: 'POST', url: '/api/v1/photo/faces/rescan/preview', headers: { authorization: PHOTO_R } },
  { name: 'photo ai rerun unknown', method: 'POST', url: '/api/v1/photo/ai/rerun', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ photoId: 'nope' }) },
  { name: 'photo ai rerun nothing selected', method: 'POST', url: '/api/v1/photo/ai/rerun', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ photoId: 'ret2', face: false, place: false }) },
  { name: 'photo ai rerun locked', method: 'POST', url: '/api/v1/photo/ai/rerun', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ photoId: 'ret2' }) },
  { name: 'photo ai rerun all', method: 'POST', url: '/api/v1/photo/ai/rerun', headers: { authorization: PHOTO_W, 'content-type': JSON_CT }, body: JSON.stringify({ photoId: 'ret1', face: true, place: true, ocr: true, activity: true }) },
  { name: 'photo faces relations after rerun', method: 'GET', url: '/api/v1/photo/faces/relations', headers: { authorization: PHOTO_R } },
  {
    name: 'photo map tile cached',
    method: 'GET',
    url: '/api/v1/photo/map/tile?z=1&x=0&y=0&server=esri',
    headers: { authorization: A },
    checkHeaders: ['content-type', 'cache-control', 'content-length'],
  },
  { name: 'photo map tile unknown server', method: 'GET', url: '/api/v1/photo/map/tile?z=1&x=0&y=0&server=nope', headers: { authorization: A } },
  { name: 'photo map tile missing z validation', method: 'GET', url: '/api/v1/photo/map/tile?x=0&y=0', headers: { authorization: A } },
  { name: 'photo map tile z high validation', method: 'GET', url: '/api/v1/photo/map/tile?z=20&x=0&y=0', headers: { authorization: A } },
  { name: 'photo map tile out of range', method: 'GET', url: '/api/v1/photo/map/tile?z=1&x=2&y=0&server=esri', headers: { authorization: A } },

  // ---- P4-T4: 旅程回放 14 路由 ----
  { name: 'photo journey state empty', method: 'GET', url: '/api/v1/photo/journey/state', headers: { authorization: JRN_R }, before: jrnFixtures },
  { name: 'photo journey home unset', method: 'GET', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_R } },
  { name: 'photo journey regions', method: 'GET', url: '/api/v1/photo/journey/regions', headers: { authorization: JRN_R } },
  { name: 'photo journey trips live', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=10', headers: { authorization: JRN_R }, capture: { jrTrip1: 'items.1.id', jrTrip2: 'items.0.id' } },
  { name: 'photo journey trips live folded', method: 'GET', url: '/api/v1/photo/journey/trips', headers: { authorization: JRN_R } },
  { name: 'photo journey trips live crossCity', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&crossCity=true', headers: { authorization: JRN_R } },
  { name: 'photo journey trips live sort km', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&sort=km', headers: { authorization: JRN_R } },
  { name: 'photo journey trips live sort photos', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&sort=photos', headers: { authorization: JRN_R } },
  { name: 'photo journey trips bad cursor', method: 'GET', url: '/api/v1/photo/journey/trips?cursor=***', headers: { authorization: JRN_R } },
  { name: 'photo journey trips bad range', method: 'GET', url: '/api/v1/photo/journey/trips?from=200&to=100', headers: { authorization: JRN_R } },
  { name: 'photo journey trips other library', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&libraryId=plib_other', headers: { authorization: JRN_R } },
  { name: 'photo journey rebuild', method: 'POST', url: '/api/v1/photo/journey/rebuild', headers: { authorization: JRN_W }, normKeys: ['builtAt'] },
  { name: 'photo journey state ready', method: 'GET', url: '/api/v1/photo/journey/state', headers: { authorization: JRN_R }, normKeys: ['builtAt'] },
  { name: 'photo journey trips stored', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=1', headers: { authorization: JRN_R }, capture: { jrCur: 'nextCursor' } },
  { name: 'photo journey trips stored page2', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=1&cursor={{cap:jrCur}}', headers: { authorization: JRN_R } },
  { name: 'photo journey trip detail', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}', headers: { authorization: JRN_R }, capture: { jrStop1: 'stops.0.id' } },
  { name: 'photo journey trip detail trip2', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip2}}', headers: { authorization: JRN_R } },
  { name: 'photo journey trip detail missing', method: 'GET', url: '/api/v1/photo/journey/trips/nope', headers: { authorization: JRN_R } },
  { name: 'photo journey frames page1', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/frames?limit=2', headers: { authorization: JRN_R }, capture: { jrFrameCur: 'nextCursor' } },
  { name: 'photo journey frames page2', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/frames?limit=2&cursor={{cap:jrFrameCur}}', headers: { authorization: JRN_R } },
  { name: 'photo journey frames by stop', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/frames?stopId={{cap:jrStop1}}&limit=10', headers: { authorization: JRN_R } },
  { name: 'photo journey frames missing trip', method: 'GET', url: '/api/v1/photo/journey/trips/nope/frames', headers: { authorization: JRN_R } },
  { name: 'photo journey frames bad cursor', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/frames?cursor=zzz', headers: { authorization: JRN_R } },
  { name: 'photo journey rename', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/rename', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ title: '北京上海五日游' }) },
  { name: 'photo journey rename empty', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/rename', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ title: '   ' }) },
  { name: 'photo journey rename missing', method: 'POST', url: '/api/v1/photo/journey/trips/nope/rename', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ title: 'x' }) },
  { name: 'photo journey hide', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/hide', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ hidden: true }) },
  { name: 'photo journey trips after hide', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1', headers: { authorization: JRN_R } },
  { name: 'photo journey trips include hidden', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&includeHidden=true', headers: { authorization: JRN_R } },
  { name: 'photo journey hide missing', method: 'POST', url: '/api/v1/photo/journey/trips/nope/hide', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ hidden: true }) },
  { name: 'photo journey unhide', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/hide', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ hidden: false }) },
  { name: 'photo journey stop rename', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/stops/{{cap:jrStop1}}/rename', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ name: '天安门' }) },
  { name: 'photo journey stop rename missing', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/stops/nope/rename', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ name: 'x' }) },
  { name: 'photo journey split edge', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/split', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ at: 20 }) },
  { name: 'photo journey split', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrTrip1}}/split', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ at: JRN_SPLIT_AT }) },
  { name: 'photo journey trips after split', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R }, capture: { jrLeft: 'items.2.id', jrRight: 'items.1.id' } },
  { name: 'photo journey trip detail right', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrRight}}', headers: { authorization: JRN_R } },
  { name: 'photo journey merge adjacent', method: 'POST', url: '/api/v1/photo/journey/trips/merge', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ tripIds: ['{{cap:jrLeft}}', '{{cap:jrRight}}'] }), capture: { jrMerged: 'trip.id' } },
  { name: 'photo journey trips after merge', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R } },
  { name: 'photo journey dissolve merged', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrMerged}}/dissolve', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo journey trips after dissolve', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R }, capture: { jrLeft2: 'items.2.id', jrRight2: 'items.1.id' } },
  { name: 'photo journey dissolve single stop', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrRight2}}/dissolve', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo journey dissolve missing', method: 'POST', url: '/api/v1/photo/journey/trips/nope/dissolve', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo journey merge far apart', method: 'POST', url: '/api/v1/photo/journey/trips/merge', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ tripIds: ['{{cap:jrLeft2}}', '{{cap:jrTrip2}}'] }) },
  { name: 'photo journey merge force', method: 'POST', url: '/api/v1/photo/journey/trips/merge', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ tripIds: ['{{cap:jrLeft2}}', '{{cap:jrTrip2}}'], force: true, title: '大环线' }), capture: { jrBig: 'trip.id' } },
  { name: 'photo journey trips after force merge', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R } },
  { name: 'photo journey dissolve big', method: 'POST', url: '/api/v1/photo/journey/trips/{{cap:jrBig}}/dissolve', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo journey home put', method: 'PUT', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ province: '广东省', city: '广州市' }), normKeys: ['builtAt'] },
  { name: 'photo journey home get', method: 'GET', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_R } },
  { name: 'photo journey trips after home', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R } },
  { name: 'photo journey trips after home include hidden', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20&includeHidden=true', headers: { authorization: JRN_R } },
  { name: 'photo journey trip detail home filtered', method: 'GET', url: '/api/v1/photo/journey/trips/{{cap:jrTrip2}}', headers: { authorization: JRN_R } },
  { name: 'photo journey home put invalid', method: 'PUT', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ province: '火星省', city: '未知市' }) },
  { name: 'photo journey home put validation', method: 'PUT', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ province: '广东省' }) },
  { name: 'photo journey home put block off', method: 'PUT', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_W, 'content-type': JSON_CT }, body: JSON.stringify({ province: '广东省', city: '广州市', block: false }) },
  { name: 'photo journey home get block off', method: 'GET', url: '/api/v1/photo/journey/home', headers: { authorization: JRN_R } },
  { name: 'photo journey trips block off', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R } },
  { name: 'photo journey rebuild again', method: 'POST', url: '/api/v1/photo/journey/rebuild', headers: { authorization: JRN_W }, normKeys: ['builtAt'] },
  { name: 'photo journey trips final', method: 'GET', url: '/api/v1/photo/journey/trips?minStops=1&limit=20', headers: { authorization: JRN_R } },

  // ---- P4-T4: 人脸簇管理 15 路由 ----
  { name: 'photo face clusters first', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&limit=50', headers: { authorization: FACE_R }, before: faceMgmtFixtures },
  { name: 'photo face clusters hidden', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&includeHidden=true&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo face clusters page1', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&limit=2', headers: { authorization: FACE_R }, capture: { faceClCur: 'nextCursor' } },
  { name: 'photo face clusters page2', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&limit=2&cursor={{cap:faceClCur}}', headers: { authorization: FACE_R } },
  { name: 'photo face clusters validation', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=0', headers: { authorization: FACE_R } },
  { name: 'photo faces list fcA', method: 'GET', url: '/api/v1/photo/faces?id=fcA&limit=2', headers: { authorization: FACE_R }, capture: { faceListCur: 'nextCursor' } },
  { name: 'photo faces list fcA page2', method: 'GET', url: '/api/v1/photo/faces?id=fcA&limit=2&cursor={{cap:faceListCur}}', headers: { authorization: FACE_R } },
  { name: 'photo faces list together', method: 'GET', url: '/api/v1/photo/faces?id=fcA&togetherWith=fcC', headers: { authorization: FACE_R } },
  { name: 'photo faces list validation', method: 'GET', url: '/api/v1/photo/faces', headers: { authorization: FACE_R } },
  { name: 'photo face image redirect no box', method: 'GET', url: '/api/v1/photo/face/image?id=fu3', headers: { authorization: FACE_R }, checkHeaders: ['location'] },
  { name: 'photo face image missing', method: 'GET', url: '/api/v1/photo/face/image?id=nope', headers: { authorization: FACE_R } },
  { name: 'photo face image validation', method: 'GET', url: '/api/v1/photo/face/image?id=', headers: { authorization: FACE_R } },
  { name: 'photo face sweep dry', method: 'POST', url: '/api/v1/photo/faces/sweep', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ dryRun: true }), normKeys: ['elapsedMs'] },
  { name: 'photo face sweep run', method: 'POST', url: '/api/v1/photo/faces/sweep', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 10 }), normKeys: ['elapsedMs'] },
  { name: 'photo face sweep dry2', method: 'POST', url: '/api/v1/photo/faces/sweep', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ dryRun: true }), normKeys: ['elapsedMs'] },
  { name: 'photo face clusters after sweep', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&includeHidden=true&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo face name', method: 'POST', url: '/api/v1/photo/faces/name', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'fcB', name: '阿蓝改' }) },
  { name: 'photo face name clear', method: 'POST', url: '/api/v1/photo/faces/name', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'fcB', name: '' }) },
  { name: 'photo face name missing', method: 'POST', url: '/api/v1/photo/faces/name', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'nope', name: 'x' }) },
  { name: 'photo face hide', method: 'POST', url: '/api/v1/photo/faces/hide', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ ids: ['fcD', 'fcE'], hidden: false }) },
  { name: 'photo face hide empty', method: 'POST', url: '/api/v1/photo/faces/hide', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ ids: [] }) },
  { name: 'photo face clusters after unhide', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo face merge candidates default', method: 'POST', url: '/api/v1/photo/faces/merge-candidates', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: '{}' },
  { name: 'photo face merge candidates params', method: 'POST', url: '/api/v1/photo/faces/merge-candidates', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ minSim: 0.3, minEvidence: 3, limit: 4 }) },
  { name: 'photo face dissolve fcG', method: 'POST', url: '/api/v1/photo/faces/dissolve', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'fcG' }) },
  { name: 'photo face dissolve missing', method: 'POST', url: '/api/v1/photo/faces/dissolve', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'nope' }) },
  { name: 'photo face merge', method: 'POST', url: '/api/v1/photo/faces/merge', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ fromId: 'fcE', toId: 'fcA' }) },
  { name: 'photo face merge missing', method: 'POST', url: '/api/v1/photo/faces/merge', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ fromId: 'nope', toId: 'fcA' }) },
  { name: 'photo face clusters after merge', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&includeHidden=true&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo face merge undo', method: 'POST', url: '/api/v1/photo/faces/merge-undo', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 1 }) },
  { name: 'photo face clusters after undo', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&includeHidden=true&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo face merge undo empty', method: 'POST', url: '/api/v1/photo/faces/merge-undo', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ limit: 5 }) },
  { name: 'photo face move to cluster', method: 'POST', url: '/api/v1/photo/faces/move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceId: 'fa4', toClusterId: 'fcB' }) },
  { name: 'photo face move to null', method: 'POST', url: '/api/v1/photo/faces/move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceId: 'fa4', toClusterId: null }) },
  { name: 'photo face move same', method: 'POST', url: '/api/v1/photo/faces/move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceId: 'fa2', toClusterId: 'fcA' }) },
  { name: 'photo face move missing', method: 'POST', url: '/api/v1/photo/faces/move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceId: 'nope' }) },
  { name: 'photo face move bad target', method: 'POST', url: '/api/v1/photo/faces/move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceId: 'fa2', toClusterId: 'nope' }) },
  { name: 'photo face batch move', method: 'POST', url: '/api/v1/photo/faces/batch-move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceIds: ['fb3', 'fb4', 'nope'], toClusterId: 'fcA' }) },
  { name: 'photo face batch move to null', method: 'POST', url: '/api/v1/photo/faces/batch-move', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceIds: ['fb3'], toClusterId: null }) },
  { name: 'photo face batch remove', method: 'POST', url: '/api/v1/photo/faces/batch-remove', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceIds: ['fb4', 'nope'] }) },
  { name: 'photo face batch remove missing', method: 'POST', url: '/api/v1/photo/faces/batch-remove', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceIds: ['nope'] }) },
  { name: 'photo face batch remove validation', method: 'POST', url: '/api/v1/photo/faces/batch-remove', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ faceIds: [] }) },
  { name: 'photo face cover', method: 'POST', url: '/api/v1/photo/faces/cover', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'fcA', photoId: 'fpA3' }) },
  { name: 'photo face cover not in cluster', method: 'POST', url: '/api/v1/photo/faces/cover', headers: { authorization: FACE_W, 'content-type': JSON_CT }, body: JSON.stringify({ clusterId: 'fcA', photoId: 'fpB1' }) },
  { name: 'photo face clusters final', method: 'GET', url: '/api/v1/photo/faces/clusters?minCount=1&includeHidden=true&limit=50', headers: { authorization: FACE_R } },
  { name: 'photo faces list fcA final', method: 'GET', url: '/api/v1/photo/faces?id=fcA&limit=50', headers: { authorization: FACE_R } },

  { name: 'ip add localhost', method: 'POST', url: '/api/v1/security/ip/add', headers: { authorization: A, 'content-type': JSON_CT }, body: JSON.stringify({ rule: '127.0.0.1' }) },
  { name: 'ip blocked me', method: 'GET', url: '/api/v1/auth/me', headers: { authorization: A } },

  // R3-3 漏测路由补齐（未鉴权 401 分支：覆盖此前 kernel-diff 未触及的 26 条操作）
  { name: 'blog tts model download unauth', method: 'POST', url: '/api/v1/blog/tts/model/download' },
  { name: 'blog tts model cancel unauth', method: 'POST', url: '/api/v1/blog/tts/model/cancel' },
  { name: 'blog mt model download unauth', method: 'POST', url: '/api/v1/blog/mt/model/download' },
  { name: 'blog mt model cancel unauth', method: 'POST', url: '/api/v1/blog/mt/model/cancel' },
  { name: 'blog warmup unauth', method: 'POST', url: '/api/v1/blog/warmup' },
  { name: 'blog preview unauth', method: 'POST', url: '/api/v1/blog/preview' },
  { name: 'discover douban unauth', method: 'GET', url: '/api/v1/discover/douban' },
  { name: 'discover douban rating unauth', method: 'GET', url: '/api/v1/discover/douban/rating' },
  { name: 'discover douban test unauth', method: 'POST', url: '/api/v1/discover/douban/test' },
  { name: 'photo faces backfill unauth', method: 'POST', url: '/api/v1/photo/faces/backfill' },
  { name: 'photo cleanup phash scan unauth', method: 'POST', url: '/api/v1/photo/cleanup/phash/scan' },
  { name: 'pt torrents unauth', method: 'GET', url: '/api/v1/pt/torrents' },
  { name: 'pt speed limit unauth', method: 'POST', url: '/api/v1/pt/speed-limit' },
  { name: 'pt transmission test unauth', method: 'POST', url: '/api/v1/pt/transmission/test' },
  { name: 'pt downloads sync status unauth', method: 'POST', url: '/api/v1/pt/downloads/sync-status' },
  { name: 'sync tasks delete unauth', method: 'POST', url: '/api/v1/sync/tasks/delete' },
  { name: 'system restart unauth', method: 'POST', url: '/api/v1/system/restart' },
  { name: 'system update restart unauth', method: 'POST', url: '/api/v1/system/update/restart' },
  { name: 'music compat collection create unauth', method: 'POST', url: '/api/v1/music/compat/collection/create' },
  { name: 'music compat lastfm config unauth', method: 'POST', url: '/api/v1/music/compat/lastfm/config' },
  { name: 'music compat playlist create unauth', method: 'POST', url: '/api/v1/music/compat/playlist/create' },
  { name: 'music compat source add unauth', method: 'POST', url: '/api/v1/music/compat/source/add' },
  { name: 'pt connection unauth', method: 'GET', url: '/api/v1/pt/connection' },
  { name: 'pt torrents net unauth', method: 'GET', url: '/api/v1/pt/torrents/net' },
  { name: 'pt torrents peers unauth', method: 'GET', url: '/api/v1/pt/torrents/peers' },
  { name: 'system terminal ws unauth', method: 'GET', url: '/api/v1/system/terminal/ws' },

];

function normStr(s, side) {
  let out = s;
  for (const from of side.repl) {
    if (from) out = out.split(from).join('<FILES_ROOT>');
  }
  out = out.replace(/https?:\/\/(?:127\.0\.0\.1|localhost)(?::\d+)?/g, '<LAN>');
  out = out.replace(/tf_\d+_[a-z0-9]+/g, 'tf_X');
  out = out.replace(/\b\d{8}-\d{6}\b/g, '<BATCH>');
  return out;
}

function norm(value, side, path = '$') {
  if (Array.isArray(value)) return value.map((v, i) => norm(v, side, `${path}[${i}]`));
  if (value && typeof value === 'object') {
    const out = {};
    for (const k of Object.keys(value)) {
      if (side.ignoreJsonPaths && side.ignoreJsonPaths.includes(`${path}.${k}`)) out[k] = '<ignored>';
      else if (k === 'traceId' || k === 'token') out[k] = `<${k}>`;
      else if (k === 'pid') out[k] = '<pid>';
      else if (k === 'taskId') out[k] = '<taskId>';
      else if (k === 'sessionId') out[k] = normStr(String(value[k]), side);
      else if (side.normKeys && side.normKeys.includes(k)) out[k] = '<ts>';
      else out[k] = norm(value[k], side, `${path}.${k}`);
    }
    return out;
  }
  if (typeof value === 'string') return normStr(value, side);
  return value;
}

function canonical(v) {
  if (Array.isArray(v)) return '[' + v.map(canonical).join(',') + ']';
  if (v && typeof v === 'object') {
    return '{' + Object.keys(v).sort().map((k) => JSON.stringify(k) + ':' + canonical(v[k])).join(',') + '}';
  }
  return JSON.stringify(v);
}

function interestingHeaders(headers) {
  const pick = [
    'content-type',
    'cache-control',
    'etag',
    'vary',
    'access-control-allow-origin',
    'access-control-allow-headers',
    'access-control-allow-methods',
    'access-control-expose-headers',
    'access-control-max-age',
    'content-encoding',
  ];
  const out = {};
  for (const k of pick) if (headers[k] !== undefined) out[k] = headers[k];
  return out;
}

function substSpec(spec, caps) {
  const sub = (s) => String(s).replace(/\{\{cap:([A-Za-z0-9_]+)\}\}/g, (m, k) => (k in caps ? String(caps[k]) : m));
  let changed = false;
  const out = Object.assign({}, spec);
  if (typeof out.url === 'string' && out.url.includes('{{cap:')) { out.url = sub(out.url); changed = true; }
  if (typeof out.body === 'string' && out.body.includes('{{cap:')) { out.body = sub(out.body); changed = true; }
  if (out.headers) {
    const h = {};
    for (const k of Object.keys(out.headers)) h[k] = typeof out.headers[k] === 'string' ? sub(out.headers[k]) : out.headers[k];
    out.headers = h;
  }
  return changed ? out : out;
}
function computeTotp(secretB32) {
  const B32 = 'ABCDEFGHIJKLMNOPQRSTUVWXYZ234567';
  const clean = String(secretB32 || '').toUpperCase().replace(/[^A-Z2-7]/g, '');
  let bits = 0, value = 0;
  const out = [];
  for (const ch of clean) {
    const idx = B32.indexOf(ch);
    if (idx < 0) continue;
    value = (value << 5) | idx;
    bits += 5;
    if (bits >= 8) { out.push((value >>> (bits - 8)) & 0xff); bits -= 8; }
  }
  const key = Buffer.from(out);
  const counter = Math.floor(Date.now() / 1000 / 30);
  const buf = Buffer.alloc(8);
  buf.writeBigUInt64BE(BigInt(counter));
  const h = require('crypto').createHmac('sha1', key).update(buf).digest();
  const off = h[h.length - 1] & 0x0f;
  const bin = ((h[off] & 0x7f) << 24) | (h[off + 1] << 16) | (h[off + 2] << 8) | h[off + 3];
  return String(bin % 1000000).padStart(6, '0');
}
function grabCaptures(spec, res, caps) {
  if (!spec.capture) return;
  try {
    const j = JSON.parse(res.body);
    for (const [name, path] of Object.entries(spec.capture)) {
      if (String(path).startsWith('@totp:')) {
        const keyName = String(path).slice(6);
        if (caps[keyName] !== undefined) caps[name] = computeTotp(caps[keyName]);
        continue;
      }
      let v = j;
      for (const seg of String(path).split('.')) v = v == null ? undefined : v[seg];
      if (v !== undefined) caps[name] = v;
    }
  } catch { /* ignore */ }
}
async function waitJobTerminal(side, spec) {
  const deadline = Date.now() + 20000;
  for (;;) {
    const r = await side.request({ method: 'GET', url: '/api/v1/system/update/status', headers: spec.headers || {} });
    let phase = '';
    try { phase = JSON.parse(r.body).job.phase; } catch { /* ignore */ }
    if (['idle', 'ready', 'failed', 'cancelled'].includes(phase)) return r;
    if (Date.now() > deadline) throw new Error('waitJob timeout, phase=' + phase + ' body=' + String(r.body).slice(0, 200));
    await new Promise((res) => setTimeout(res, 50));
  }
}
// P3-T2 files.index：轮询 /files/index/status 直到索引完成（indexed>0 / batches>0 / running=true）
// 且核心字段连续两次一致（避免恰好停在最后一批空 done 批次落库前的瞬间）。
async function waitTaskTerminal(side, spec, resp) {
  let id = '';
  try {
    const j = JSON.parse(resp.body);
    id = j.jobId || j.taskId || '';
  } catch { /* ignore */ }
  if (!id) throw new Error('waitTask: no jobId in ' + String(resp.body).slice(0, 200));
  const deadline = Date.now() + 30000;
  for (;;) {
    const r = await side.request({
      method: 'GET',
      url: '/api/v1/tasks/' + encodeURIComponent(id),
      headers: spec.headers || {},
    });
    let state = '';
    try {
      state = JSON.parse(r.body).state;
    } catch { /* ignore */ }
    if (['done', 'failed', 'canceled'].includes(state)) {
      if (state !== 'done') {
        throw new Error('waitTask ended ' + state + ' ' + String(r.body).slice(0, 300));
      }
      return resp;
    }
    if (Date.now() > deadline) {
      let extra = '';
      try {
        const lr = await side.request({ method: 'GET', url: '/api/v1/tasks?limit=30', headers: spec.headers || {} });
        extra = ' tasks=' + String(lr.body).slice(0, 1500);
      } catch { /* ignore */ }
      throw new Error('waitTask timeout state=' + state + ' body=' + String(r.body).slice(0, 300) + extra);
    }
    await new Promise((res) => setTimeout(res, 50));
  }
}
async function waitIndexTerminal(side, spec) {
  const deadline = Date.now() + 20000;
  let lastCore = '';
  let stable = 0;
  for (;;) {
    const r = await side.request({ method: 'GET', url: '/api/v1/files/index/status', headers: spec.headers || {} });
    let j = null;
    try { j = JSON.parse(r.body); } catch { /* ignore */ }
    if (j && j.indexed > 0 && j.batches > 0 && j.running === true) {
      const core = JSON.stringify([j.root, j.indexed, j.lastSeq, j.running, j.batches]);
      if (core === lastCore) stable += 1;
      else { lastCore = core; stable = 0; }
      if (stable >= 2) return r;
    }
    if (Date.now() > deadline) throw new Error('waitIndex timeout body=' + String(r.body).slice(0, 200));
    await new Promise((res) => setTimeout(res, 50));
  }
}
async function startTs(dataDir, filesRoot) {
  process.env.COLANAS_LOG_FILE = '0';
  process.env.LOG_LEVEL = 'silent';
  process.env.COLANAS_CLI_HOME = path.join(dataDir, 'cli-home');
  process.env.COLANAS_CLI_NO_PATH = '1';
  process.env.USERPROFILE = path.join(dataDir, 'home');
  process.env.HOME = path.join(dataDir, 'home');
  process.env.LOCALAPPDATA = path.join(dataDir, 'home', 'AppData', 'Local');
  process.env.APPDATA = path.join(dataDir, 'home', 'AppData', 'Roaming');
  process.env.COLANAS_DEV_TOKEN = '1';
  process.env.COLANAS_JWT_SECRET = SECRET;
  process.env.COLANAS_DEV_INSTANCE = '';
  process.env.COLANAS_KERNEL_TEMPLATE = TEMPLATE;
  process.env.COLANAS_FILES_ROOT = filesRoot;
  delete process.env.COLANAS_WEB_DIR;
  process.chdir(root);
  const { startKernel } = require(path.join(root, 'dist', 'kernel', 'index.js'));
  const k = await startKernel({ dataDir, port: 0, listen: false });
  return {
    async request(r) {
      const headers = Object.assign({}, r.headers || {});
      if (r.deepJson) headers['accept-encoding'] = 'identity';
      const res = await k.app.inject({ method: r.method, url: r.url, headers, payload: r.body });
      return { status: res.statusCode, headers: res.headers, body: res.body };
    },
    async close() {
      await k.app.close();
    },
  };
}

function startRust(dataDir, filesRoot) {
  const binArg = process.argv.find((a) => a.startsWith('--rust-bin='));
  const bin = binArg
    ? binArg.slice('--rust-bin='.length)
    : path.join(root, 'Rust', 'target', 'debug', 'colanas-server.exe');
  if (!fs.existsSync(bin)) throw new Error('rust binary not found: ' + bin);
  const env = Object.assign({}, process.env, {
    COLANAS_DATA_DIR: dataDir,
    PORT: '0',
    // 测试机上有长跑后台任务（video.actor.profile 等）会占满默认 worker 槽；
    // 调高并发避免新入队的 photo.ai.scan 在整轮 diff 期间一直 pending。
    COLANAS_TASK_CONCURRENCY: '8',
    COLANAS_DEV_TOKEN: '1',
    COLANAS_JWT_SECRET: SECRET,
    COLANAS_CONTRACTS_DIR: path.join(root, 'contracts'),
    COLANAS_LOG_FILE: '0',
    LOG_LEVEL: 'warn',
    COLANAS_KERNEL_TEMPLATE: fs.existsSync(TEMPLATE) ? TEMPLATE : '',
    COLANAS_WEB_DIR: WEB_DIR,
    COLANAS_FILES_ROOT: filesRoot,
    COLANAS_CLI_HOME: path.join(dataDir, 'cli-home'),
    COLANAS_CLI_NO_PATH: '1',
    USERPROFILE: path.join(dataDir, 'home'),
    HOME: path.join(dataDir, 'home'),
    LOCALAPPDATA: path.join(dataDir, 'home', 'AppData', 'Local'),
    APPDATA: path.join(dataDir, 'home', 'AppData', 'Roaming'),
  });
  delete env.COLANAS_DEV_INSTANCE;
  const child = spawn(bin, ['serve'], { env, stdio: ['ignore', 'pipe', 'pipe'] });
  let stderr = '';
  child.stderr.on('data', (d) => (stderr += d.toString()));
  return new Promise((resolve, reject) => {
    let buf = '';
    let settled = false;
    const timer = setTimeout(() => {
      if (!settled) {
        settled = true;
        child.kill();
        reject(new Error('rust server did not start in 20s; stderr=' + stderr.slice(0, 2000)));
      }
    }, 20000);
    child.stdout.on('data', (d) => {
      buf += d.toString();
      const m = /LISTENING (\d+)/.exec(buf);
      if (m && !settled) {
        settled = true;
        clearTimeout(timer);
        const port = Number(m[1]);
        resolve({
          port,
          async request(r) {
            const headers = Object.assign({}, r.headers || {});
            const init = { method: r.method, headers, redirect: 'manual' };
            if (r.body !== undefined && r.method !== 'GET' && r.method !== 'HEAD') {
              // fetch 会给字符串 body 自动补 text/plain；用 Buffer 保持「无 Content-Type 但有 body」的原样
              const hasCtype = Object.keys(headers).some((k) => k.toLowerCase() === 'content-type');
              init.body = hasCtype ? r.body : Buffer.from(r.body);
            }
            const res = await fetch(`http://127.0.0.1:${port}${r.url}`, init);
            const text = await res.text();
            const h = {};
            res.headers.forEach((v, k) => (h[k.toLowerCase()] = v));
            return { status: res.status, headers: h, body: text };
          },
          async close() {
            child.kill();
          },
        });
      }
    });
    child.on('exit', (code) => {
      if (!settled) {
        settled = true;
        clearTimeout(timer);
        reject(new Error(`rust server exited early code=${code}; stderr=${stderr.slice(0, 2000)}`));
      }
    });
  });
}

function compareOne(spec, a, b, sides) {
  const diffs = [];
  if (a.status !== b.status) diffs.push(`status ts=${a.status} rust=${b.status}`);
  const ctA = a.headers['content-type'] || '';
  const ctB = b.headers['content-type'] || '';
  if (ctA !== ctB) diffs.push(`content-type ts=${ctA} rust=${ctB}`);
  if (spec.checkHeaders) {
    for (const h of spec.checkHeaders) {
      const va = a.headers[h] === undefined ? '<none>' : a.headers[h];
      const vb = b.headers[h] === undefined ? '<none>' : b.headers[h];
      if (va !== vb) diffs.push(`header ${h} ts=${JSON.stringify(va)} rust=${JSON.stringify(vb)}`);
    }
  }

  if (!spec.headersOnly && !spec.corsCheck && !spec.statusOnly) {
    const isJson = ctA.includes('application/json') && ctB.includes('application/json');
    if (spec.deepJson && isJson) {
      try {
        const ja = JSON.parse(a.body);
        const jb = JSON.parse(b.body);
        if (canonical(ja) !== canonical(jb)) {
          // find first differing path
          const d = firstJsonDiff(ja, jb, '$');
          diffs.push('json diff at ' + (d || '?'));
        }
      } catch (e) {
        diffs.push('json parse: ' + e.message);
      }
    } else if (isJson && a.body.length > 0 && b.body.length > 0) {
      const ja = norm(JSON.parse(a.body), sides.ts);
      const jb = norm(JSON.parse(b.body), sides.rs);
      if (canonical(ja) !== canonical(jb)) {
        const d = firstJsonDiff(ja, jb, '$');
        diffs.push('json diff at ' + (d || '?'));
      }
    } else if (spec.rawText || !isJson) {
      if (a.body !== b.body) {
        diffs.push(`text body differs ts.len=${a.body.length} rust.len=${b.body.length} ts.head=${JSON.stringify(a.body.slice(0, 120))} rust.head=${JSON.stringify(b.body.slice(0, 120))}`);
      }
    }
  }
  if (spec.corsCheck || spec.headersOnly) {
    const ha = interestingHeaders(a.headers);
    const hb = interestingHeaders(b.headers);
    if (canonical(ha) !== canonical(hb)) diffs.push(`headers ts=${JSON.stringify(ha)} rust=${JSON.stringify(hb)}`);
  }
  return diffs;
}

function firstJsonDiff(a, b, p) {
  if (typeof a !== typeof b) return `${p}: type ts=${typeof a} rust=${typeof b} (${JSON.stringify(a)} vs ${JSON.stringify(b)})`;
  if (a === null || b === null || typeof a !== 'object') {
    return a === b ? null : `${p}: ts=${JSON.stringify(a)} rust=${JSON.stringify(b)}`;
  }
  if (Array.isArray(a) !== Array.isArray(b)) return `${p}: array vs object`;
  if (Array.isArray(a)) {
    if (a.length !== b.length) return `${p}: len ts=${a.length} rust=${b.length}`;
    for (let i = 0; i < a.length; i++) {
      const d = firstJsonDiff(a[i], b[i], `${p}[${i}]`);
      if (d) return d;
    }
    return null;
  }
  const keys = new Set([...Object.keys(a), ...Object.keys(b)]);
  for (const k of keys) {
    if (!(k in a)) return `${p}.${k}: missing in ts`;
    if (!(k in b)) return `${p}.${k}: missing in rust`;
    const d = firstJsonDiff(a[k], b[k], `${p}.${k}`);
    if (d) return d;
  }
  return null;
}

function setupFiles(dir) {
  fs.mkdirSync(path.join(dir, 'sub', 'nested'), { recursive: true });
  const fixture = {
    'a.txt': 'hello world',
    'empty.txt': '',
    'sub/b.txt': 'bbb',
    '中文 名.md': '# 标题',
    'pic.png': PNG_1X1,
  };
  for (const [rel, content] of Object.entries(fixture)) {
    const p = path.join(dir, ...rel.split('/'));
    fs.writeFileSync(p, content);
    fs.utimesSync(p, FIXED_MTIME, FIXED_MTIME);
  }
}

let syncFixturesDone = false;
function putSyncFile(root, rel, content) {
  const p = path.join(root, ...rel.split('/'));
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, content);
  fs.utimesSync(p, FIXED_MTIME, FIXED_MTIME);
}
function syncFixtures() {
  if (syncFixturesDone) return;
  syncFixturesDone = true;
  const files = {
    'syncsrc/a.txt': 'same',
    'syncsrc/b.txt': 'bbbb',
    'syncsrc/c.txt': 'ab',
    'syncdst/a.txt': 'same',
    'syncdst/c.txt': 'xy',
    'syncdst/d.txt': 'dd',
    'syncver/doc.txt': 'v1',
    'syncver/newremote.txt': 'new',
    'syncver/sub/deep.txt': 'deep',
    'syncver/keep.log': 'k',
    'syncver/skip.tmp': 'tmp',
    'syncrep/r1.txt': 'r1',
    'syncrep/r2.txt': 'r2',
  };
  for (const root of [tsFilesDir, rsFilesDir]) {
    for (const [rel, content] of Object.entries(files)) putSyncFile(root, rel, content);
  }
}
function resetSyncConflictFile() {
  for (const root of [tsFilesDir, rsFilesDir]) {
    const p = path.join(root, 'syncdst', 'c.txt');
    fs.writeFileSync(p, 'xy');
    fs.utimesSync(p, FIXED_MTIME, FIXED_MTIME);
  }
}

let discoverFixturesDone = false;
function putDiscoverFile(rootDir, rel, content) {
  const p = path.join(rootDir, ...rel.split('/'));
  fs.mkdirSync(path.dirname(p), { recursive: true });
  fs.writeFileSync(p, content);
}
function discoverFixtures() {
  if (discoverFixturesDone) return;
  discoverFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const nfoA = `<?xml version="1.0" encoding="utf-8"?>
<movie>
  <title>  测试 标题  </title>
  <plot><![CDATA[<b>剧情</b> &amp; 更多]]></plot>
  <year>2020-05</year>
  <genre>动作 / 科幻</genre>
  <rating>8.5</rating>
</movie>`;
  const nfoB = `<movie><title>第二部</title><outline>简介二 &lt;x&gt;</outline><premiered>2019-01-01</premiered><rating>7</rating></movie>`;
  for (const dir of [tsFilesDir, rsFilesDir]) {
    putDiscoverFile(dir, 'nfo_a/film.nfo', nfoA);
    putDiscoverFile(dir, 'nfo_b/movie.nfo', nfoB);
  }
  const cachedHash = b64url(Buffer.from('w342:/cached.jpg', 'utf8'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const p1 = path.join(dd, 'discover-images', 'w342', cachedHash + '.img');
    fs.mkdirSync(path.dirname(p1), { recursive: true });
    fs.writeFileSync(p1, 'FAKEIMG');
    const p2 = path.join(dd, 'discover-douban-images', 'w500', 'd.img');
    fs.mkdirSync(path.dirname(p2), { recursive: true });
    fs.writeFileSync(p2, 'DOU');
  }
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const card1 = { id: 21, mediaType: 'movie', title: '豆瓣一', originalTitle: '豆瓣一', overview: '', posterPath: null, backdropPath: null, year: 2024, rating: null, ratingDouban: 9.1, doubanId: 'd1', doubanUrl: 'https://movie.douban.com/subject/1/', posterUrl: 'https://img/d1.jpg', rank: 1 };
  const card2 = { id: 22, mediaType: 'movie', title: '豆瓣二', originalTitle: '豆瓣二', overview: '', posterPath: null, backdropPath: null, year: 2023, rating: null, ratingDouban: 8.2, doubanId: 'd2', doubanUrl: 'https://movie.douban.com/subject/2/', posterUrl: 'https://img/d2.jpg', rank: 2 };
  const freshPayload = JSON.stringify({ page: 1, total_pages: 9, results: [{ id: 302, title: '新鲜快照片', original_title: 'Fresh Snap', overview: '新', poster_path: '/f.jpg', release_date: '2022-02-02', vote_average: 7.7 }] });
  const oldPayload = JSON.stringify({ page: 2, total_pages: 9, results: [{ id: 301, title: '快照片', original_title: 'Snap', overview: '旧数据', poster_path: '/s.jpg', backdrop_path: null, release_date: '2020-02-02', vote_average: 6.6 }] });
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare('insert or replace into video_libraries (id,name,root_path,created_at,lib_type) values (?,?,?,?,?)');
    insLib.run('libA', 'A Movie', 'movies', now, 'movie');
    insLib.run('libB', 'B TV', 'tv', now, 'tv');
    insLib.run('libC', 'C Mixed', 'mix', now, 'mixed');
    insLib.run('libD', 'D Empty', '', now, '');
    const insSrc = db.prepare('insert or replace into video_library_sources (id,library_id,root_path,created_at) values (?,?,?,?)');
    insSrc.run('sA1', 'libA', 'movies', now);
    insSrc.run('sA2', 'libA', 'movies2', now);
    insSrc.run('sC1', 'libC', 'mix_over', now);
    const insItem = db.prepare('insert or replace into video_items (id,library_id,rel_path,title,size,mtime,created_at,nfo_tmdb_id) values (?,?,?,?,?,?,?,?)');
    insItem.run('vi1', 'libA', 'nfo_a/film.mkv', 'NFO 一号', 0, 0, now, null);
    insItem.run('vi2', 'libA', 'nfo_b/ep.mkv', 'NFO 二号', 0, 0, now, null);
    insItem.run('vi3', 'libA', 'nfo_c/none.mkv', '无 NFO 三', 0, 0, now, 101);
    insItem.run('viB', 'libB', 'nfo_d/none.mkv', '剧集无 NFO', 0, 0, now, null);
    const insMeta = db.prepare('insert or replace into video_meta (item_id,plot,year,genre,rating,updated_at) values (?,?,?,?,?,?)');
    insMeta.run('vi1', '旧简介一', 2001, '旧类型', 6.5, 1000);
    insMeta.run('vi2', null, null, null, null, 2000);
    insMeta.run('viB', '剧集旧简介', 2022, '剧', 8.1, 1500);
    const insCat = db.prepare('insert or replace into media_catalog (catalog_type,key,payload,item_count,snapshot_at) values (?,?,?,?,?)');
    insCat.run('tmdb', 'catalog:movie:top_rated:3', freshPayload, 1, now - 1000);
    insCat.run('jp_rank', 'jp:rank:1', '[]', 3, now - 200);
    insCat.run('tmdb', 'catalog:movie:upcoming:9', oldPayload, 1, now - 8 * 86400);
    db.prepare('insert or replace into discover_favorites (uid,media_type,tmdb_id,created_at,state,updated_at) values (?,?,?,?,?,?)').run('admin', 'movie', 102, 500, 'downloaded', 500);
    db.prepare('insert or replace into pt_downloads (id,uid,site_id,torrent_id,title,status,created_at,media_id,media_type) values (?,?,?,?,?,?,?,?,?)').run('pd1', 'admin', 's', 't', '下载片', 'paused', 1, 102, 'movie');
    const insRating = db.prepare('insert or replace into douban_ratings (media_id,media_type,douban_id,title,year,rating,vote_count,url,updated_at) values (?,?,?,?,?,?,?,?,?)');
    insRating.run(550, 'movie', 'd550', null, null, 9.0, 100, 'u550', now);
    insRating.run(101, 'movie', 'd101', null, null, 9.3, 77, 'u101', now);
    insRating.run(42, 'movie', 'd42', null, null, 8.8, 123, 'u42', now);
    insRating.run(900, 'movie', 'd900', null, null, 8.0, 1, 'u900', now - 8 * 86400);
    const insChart = db.prepare('insert or replace into douban_chart (kind,code,douban_id,rank,title,rating,payload,updated_at) values (?,?,?,?,?,?,?,?)');
    insChart.run('movie', 'hot', 'd1', 1, '豆瓣一', 9.1, JSON.stringify(card1), now);
    insChart.run('movie', 'hot', 'd2', 2, '豆瓣二', 8.2, JSON.stringify(card2), now);
    db.close();
  }
}
let staleSnapshotSeeded = false;
function seedStaleSnapshot() {
  if (staleSnapshotSeeded) return;
  staleSnapshotSeeded = true;
  const now = Math.floor(Date.now() / 1000);
  const payload = JSON.stringify({ page: 2, total_pages: 9, results: [{ id: 301, title: '快照片', original_title: 'Snap', overview: '旧数据', poster_path: '/s.jpg', backdrop_path: null, release_date: '2020-02-02', vote_average: 6.6 }] });
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('insert or replace into media_catalog (catalog_type,key,payload,item_count,snapshot_at) values (?,?,?,?,?)').run('tmdb', 'catalog:movie:popular:2', payload, 1, now - 8 * 86400);
    db.close();
  }
}
let videoQueryFixturesDone = false;
function videoQueryFixtures() {
  if (videoQueryFixturesDone) return;
  videoQueryFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_movie', '电影库', 'movies', now, 3, 'movie', 0, 'local', 1, 1, 1);
    insLib.run('vlib_jp', '日影库', 'jp', now, 2, 'jp_movie', 1, 'local', 1, 1, 0);
    insLib.run('vlib_tv', '剧集库', 'tv', now, 3, 'tv', 0, 'local', 1, 1, 1);
    insLib.run('vlib_smb_off', '离线SMB', '//nas/share/offline', now, 1, 'movie', 0, 'smb', 0, 1, 0);
    const insSrc = db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`);
    insSrc.run('vsrc_movie1', 'vlib_movie', 'movies', now, 'local', 0, 0);
    insSrc.run('vsrc_movie2', 'vlib_movie', 'movies2', now, 'local', 0, 1);
    insSrc.run('vsrc_jp', 'vlib_jp', 'jp', now, 'local', 0, 0);
    insSrc.run('vsrc_smb', 'vlib_smb_off', '//nas/share/offline', now, 'smb', 0, 0);
    const itemStmt = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,duration,width,height,
       video_codec,audio_codec,container,has_subtitle,series,season,episode,code,uncensored,chinese_sub,
       is_4k,hdr10,hdr10plus,hlg,dolby_vision,dolby_atmos,nfo_name,nfo_original_name,nfo_year,nfo_score,
       nfo_overview,nfo_runtime,nfo_release_date,nfo_studio,nfo_genres,nfo_regions,nfo_actors,nfo_directors,
       nfo_poster,nfo_thumb,nfo_imdb_id,nfo_douban_id,nfo_tmdb_id,nfo_source,search_pinyin)
      values (@id,@library_id,@rel_path,@title,@size,@mtime,@created_at,@media_type,@duration,@width,@height,
       @video_codec,@audio_codec,@container,@has_subtitle,@series,@season,@episode,@code,@uncensored,@chinese_sub,
       @is_4k,@hdr10,@hdr10plus,@hlg,@dolby_vision,@dolby_atmos,@nfo_name,@nfo_original_name,@nfo_year,@nfo_score,
       @nfo_overview,@nfo_runtime,@nfo_release_date,@nfo_studio,@nfo_genres,@nfo_regions,@nfo_actors,@nfo_directors,
       @nfo_poster,@nfo_thumb,@nfo_imdb_id,@nfo_douban_id,@nfo_tmdb_id,@nfo_source,@search_pinyin)`);
    const baseItem = {
      size: 1000, mtime: now - 100, created_at: now - 1000, media_type: 'video', duration: null,
      width: null, height: null, video_codec: null, audio_codec: null, container: 'mkv', has_subtitle: 0,
      series: null, season: null, episode: null, code: null, uncensored: 0, chinese_sub: 0,
      is_4k: 0, hdr10: 0, hdr10plus: 0, hlg: 0, dolby_vision: 0, dolby_atmos: 0,
      nfo_name: null, nfo_original_name: null, nfo_year: null, nfo_score: null, nfo_overview: null,
      nfo_runtime: null, nfo_release_date: null, nfo_studio: null, nfo_genres: null, nfo_regions: null,
      nfo_actors: null, nfo_directors: null, nfo_poster: null, nfo_thumb: null, nfo_imdb_id: null,
      nfo_douban_id: null, nfo_tmdb_id: null, nfo_source: null, search_pinyin: null,
    };
    const addItem = (o) => itemStmt.run({ ...baseItem, ...o });
    addItem({
      id: 'vm1', library_id: 'vlib_movie', rel_path: 'movies/a.mkv', title: 'Dune.Part.Two.2024.2160p.mkv',
      size: 1000, mtime: now - 100, duration: 9000000, width: 3840, height: 2160,
      video_codec: 'hevc', audio_codec: 'eac3', has_subtitle: 1, chinese_sub: 1, is_4k: 1, hdr10: 1, dolby_atmos: 1,
      nfo_name: '沙丘2', nfo_original_name: 'Dune: Part Two', nfo_year: 2024, nfo_score: 8.6,
      nfo_overview: '科幻史诗', nfo_runtime: 166, nfo_release_date: '2024-03-01', nfo_studio: 'Legendary',
      nfo_genres: '["科幻","动作","单体作品"]', nfo_regions: '["美国"]',
      nfo_actors: '["提莫西·查拉梅"]', nfo_directors: '["丹尼斯·维伦纽瓦"]',
      nfo_poster: '/posters/dune.jpg', nfo_imdb_id: 'tt15239678', nfo_douban_id: 'dune2', nfo_tmdb_id: 693134,
      nfo_source: 'tmdb', search_pinyin: 'shaqiu2 dune part two',
    });
    addItem({
      id: 'vm2', library_id: 'vlib_movie', rel_path: 'movies2/b.mkv', title: 'Interstellar.2014.1080p.mkv',
      size: 2000, mtime: now - 200, duration: 7200000, width: 1920, height: 1080, hlg: 1,
      nfo_original_name: 'Interstellar', nfo_score: 9, nfo_genres: '动作 / 冒险',
      nfo_regions: '["美国","英国"]', nfo_actors: '["马修·麦康纳"]', nfo_directors: '["克里斯托弗·诺兰"]',
      nfo_poster: '', search_pinyin: 'interstellar',
    });
    addItem({
      id: 'vm3', library_id: 'vlib_movie', rel_path: 'movies2/[流浪地球 2].2023.mkv',
      title: '[流浪地球 2].2023.mkv', size: 3000, mtime: now - 300, duration: 3600000,
      width: 1920, height: 1080, nfo_score: 7.9, nfo_genres: '["科幻","冒险"]', search_pinyin: 'liu lang di qiu 2',
    });
    addItem({
      id: 'vjp1', library_id: 'vlib_jp', rel_path: 'jp/ABF-017-UC.ltx.4k.mkv', title: 'ABF-017-UC.ltx.4k.mkv',
      size: 4000, mtime: now - 50, duration: 5400000, width: 3840, height: 2160,
      code: 'ABF-017', uncensored: 1, chinese_sub: 1, is_4k: 1, hdr10: 1,
      nfo_name: 'ABF-017 中文标题', nfo_original_name: 'ABF-017', nfo_year: 2024, nfo_score: 7.5,
      nfo_genres: '["单体作品","剧情"]', nfo_regions: '["日本"]', nfo_actors: '["某演员"]',
      nfo_directors: '[]', nfo_poster: '/jp/p1.jpg', nfo_tmdb_id: 9001, nfo_source: 'javdb',
      search_pinyin: 'abf017',
    });
    addItem({
      id: 'vjp2', library_id: 'vlib_jp', rel_path: 'jp/XYZ-123.ltx.mkv', title: 'XYZ-123.ltx.mkv',
      size: 4100, mtime: now - 60, duration: 600000, width: 1920, height: 1080,
      code: 'XYZ-123', hdr10plus: 1, nfo_genres: '["单体作品","喜剧"]', nfo_actors: '["某演员"]',
      search_pinyin: 'xyz123',
    });
    addItem({
      id: 'vtv1', library_id: 'vlib_tv', rel_path: 'tv/thelast/s01e01.mkv', title: 'The.Last.of.Us.S01E01.mkv',
      size: 5000, mtime: now - 400, duration: 3600000, width: 1920, height: 1080,
      series: 'The.Last.of.Us', season: 1, episode: 1, nfo_name: '第1集',
      nfo_genres: '["剧情","科幻"]', search_pinyin: 'zui hou de wo men',
    });
    addItem({
      id: 'vtv2', library_id: 'vlib_tv', rel_path: 'tv/thelast/s01e02.mkv', title: 'The.Last.of.Us.S01E02.mkv',
      size: 5100, mtime: now - 250, duration: 3600000, width: 1920, height: 1080,
      series: 'The.Last.of.Us', season: 1, episode: 2, nfo_name: '第2集',
      nfo_genres: '["剧情","科幻"]', nfo_poster: '/tv/s01e02.jpg', nfo_thumb: '/tv/s01e02_thumb.jpg',
      search_pinyin: 'zui hou de wo men',
    });
    addItem({
      id: 'vtv3', library_id: 'vlib_tv', rel_path: 'tv/thelast/s01e03.mkv', title: 'The.Last.of.Us.S01E03.mkv',
      size: 5200, mtime: now - 300, duration: 3600000, width: 1920, height: 1080,
      series: 'The.Last.of.Us', season: 1, episode: 3,
      nfo_genres: '["剧情","科幻"]', search_pinyin: 'zui hou de wo men',
    });
    addItem({
      id: 'voff1', library_id: 'vlib_smb_off', rel_path: '//nas/share/offline/off.mkv', title: 'Offline.mkv',
      size: 6000, mtime: now - 10, duration: 1000000, width: 1920, height: 1080,
      nfo_name: '离线片', nfo_genres: '["离线题材"]', search_pinyin: 'lixian',
    });

    const insWatch = db.prepare('insert or replace into video_watch (owner_id,item_id,watched_at) values (?,?,?)');
    insWatch.run('admin', 'vm1', now - 10);
    insWatch.run('admin', 'vtv1', now - 20);
    const insProg = db.prepare('insert or replace into video_progress (item_id,owner_id,position,percent,updated_at) values (?,?,?,?,?)');
    insProg.run('vm1', 'admin', '', 100, now);
    insProg.run('vm2', 'admin', '', 30, now);
    insProg.run('vtv2', 'admin', '', 40, now);

    const insActor = db.prepare('insert or replace into jp_actors (id,name,thumb_path,avatar_file,profile,updated_at) values (?,?,?,?,?,?)');
    insActor.run('actor1', '某演员', 'https://img/a.jpg', null, null, now);
    insActor.run('actor2', '无图演员', null, null, '{"avatarUrl":"https://img/actor_unknow.jpg"}', now);
    db.prepare('insert or replace into jp_actor_items (actor_id,item_id) values (?,?)').run('actor1', 'vjp1');
    db.prepare('insert or replace into jp_actor_items (actor_id,item_id) values (?,?)').run('actor1', 'vjp2');

    const insCol = db.prepare(`insert or replace into video_collections
      (id,uid,name,kind,description,cover_item_id,sort_order,created_at,updated_at) values (?,?,?,?,?,?,?,?,?)`);
    insCol.run('vcol1', 'admin', '我的合集', 'custom', '简介', null, 2, now - 900, now - 800);
    insCol.run('vcol2', 'admin', '目标合集', 'custom', null, null, 1, now - 900, now - 700);
    db.prepare('delete from video_collection_items where collection_id in (?,?)').run('vcol1', 'vcol2');
    const insCI = db.prepare('insert or replace into video_collection_items (collection_id,item_id,added_at) values (?,?,?)');
    insCI.run('vcol1', 'vm1', 100);
    insCI.run('vcol1', 'vtv1', 200);
    insCI.run('vcol1', 'vtv2', 300);
    insCI.run('vcol1', 'vm2', 400);
    insCI.run('vcol1', 'voff1', 50);
    insCI.run('vcol2', 'vm1', 999);
    insCI.run('vcol2', 'vm3', 500);
    db.close();
  }
}

let videoSeriesFixturesDone = false;
function videoSeriesFixtures() {
  if (videoSeriesFixturesDone) return;
  videoSeriesFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,width,height,mime,created_at)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vimg1', 'vlib_movie', 'movies/cover.jpg', 'cover', 1700000000, 111, 1700000000000, 800, 1200, 'image/jpeg', now);
    const ins = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,duration,width,height,
       series,season,episode,container,nfo_name,search_pinyin)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const add = (id, rel, title, size, mtime, series, season, episode, pinyin) =>
      ins.run(id, 'vlib_tv', rel, title, size, mtime, now, 'video', null, 1920, 1080,
        series, season, episode, 'mkv', null, pinyin);
    add('vgap11', 'tv/gap/s01e01.mkv', 'Gap.Show.S01E01.mkv', 7001, now - 90, 'Gap.Show', 1, 1, 'gap show');
    add('vgap13', 'tv/gap/s01e03.mkv', 'Gap.Show.S01E03.mkv', 7003, now - 91, 'Gap.Show', 1, 3, 'gap show');
    add('vgap15', 'tv/gap/s01e05.mkv', 'Gap.Show.S01E05.mkv', 7005, now - 92, 'Gap.Show', 1, 5, 'gap show');
    add('vgap21', 'tv/gap/s02e01.mkv', 'Gap.Show.S02E01.mkv', 7006, now - 80, 'Gap.Show', 2, 1, 'gap show');
    add('vgap22', 'tv/gap/s02e02.mkv', 'Gap.Show.S02E02.mkv', 7007, now - 81, 'Gap.Show', 2, 2, 'gap show');
    add('valpha11', 'tv/alpha/s01e01.mkv', 'Alpha.Show.S01E01.mkv', 7101, now - 150, 'Alpha.Show', 1, 1, 'alpha show');
    add('valpha12', 'tv/alpha/s01e02.mkv', 'Alpha.Show.S01E02.mkv', 7102, now - 140, 'Alpha.Show', 1, 2, 'alpha show');
    db.close();
  }
}

let videoListFixturesDone = false;
function videoListFixtures() {
  if (videoListFixturesDone) return;
  videoListFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const files = [
    'movies/a.mkv', 'movies2/b.mkv', 'movies2/[流浪地球 2].2023.mkv',
    'jp/ABF-017-UC.ltx.4k.mkv', 'jp/XYZ-123.ltx.mkv',
    'tv/thelast/s01e01.mkv', 'tv/thelast/s01e02.mkv', 'tv/thelast/s01e03.mkv',
    'tv/gap/s01e01.mkv', 'tv/gap/s01e03.mkv', 'tv/gap/s01e05.mkv', 'tv/gap/s02e01.mkv', 'tv/gap/s02e02.mkv',
    'tv/alpha/s01e01.mkv', 'tv/alpha/s01e02.mkv',
    'movies/cover.jpg', 'movies/delta.jpg', 'movies/echo.jpg',
    'mix/apple.mp4', 'mix/Apple.2024.jpg', 'mix/banana.jpg', 'mix/sub/cherry.jpg',
  ];
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    for (const rel of files) putSyncFile(fsRoot, rel, 'x');
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('update image_items set natural_name=?, dir_path=?, created_at=?, taken_at=?, mtime=?, width=?, height=? where id=?')
      .run('cover', 'movies/', 1700000000, 1700000000, 1700000000000, 800, 1200, 'vimg1');
    const insImg = db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,width,height,mime,created_at,natural_name,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insImg.run('vimg2', 'vlib_movie', 'movies/delta.jpg', 'Delta', 1700000200, 222, 1700000002000, 100, 200, 'image/jpeg', 1700000002, 'delta', 'movies/');
    insImg.run('vimg3', 'vlib_movie', 'movies/echo.jpg', 'Echo', 1700000400, 333, 1700000003000, 300, 400, 'image/jpeg', 1700000003, 'echo', 'movies/');
    insImg.run('vimgmix_same', 'vlib_mixed', 'mix/Apple.2024.jpg', 'Apple.2024.mkv', 1700000100, 400, 1700000001500, 1200, 1800, 'image/jpeg', 1700000004, 'apple 2024', 'mix/');
    insImg.run('vimgmix1', 'vlib_mixed', 'mix/banana.jpg', 'Banana', 1700000200, 200, 1700000002500, 800, 600, 'image/jpeg', 1700000002, 'banana', 'mix/');
    insImg.run('vimgmix3', 'vlib_mixed', 'mix/sub/cherry.jpg', 'Cherry', 1700000300, 300, 1700000003500, 640, 480, 'image/jpeg', 1700000003, 'cherry', 'mix/sub/');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_mixed', '混合库', 'mix', now, 4, 'mixed', 0, 'local', 1, 1, 1);
    insLib.run('vlib_prune', '待清理库', 'prune', now, 1, 'movie', 0, 'local', 1, 1, 1);
    insLib.run('vlib_prunefolder', '待清理目录库', 'pf', now, 1, 'mixed', 0, 'local', 1, 1, 1);
    const insSrc = db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`);
    insSrc.run('vsrc_mix', 'vlib_mixed', 'mix', now, 'local', 0, 0);
    insSrc.run('vsrc_prune', 'vlib_prune', 'prune', now, 'local', 0, 0);
    insSrc.run('vsrc_pf', 'vlib_prunefolder', 'pf', now, 'local', 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,duration,width,height,container,has_subtitle,
       series,season,episode,nfo_name,nfo_year,nfo_score,nfo_genres,nfo_regions,nfo_actors,nfo_directors,
       nfo_poster,nfo_thumb,search_pinyin,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insV.run('vmix1', 'vlib_mixed', 'mix/apple.mp4', 'Apple.2024.mkv', 500, 1700000001000, 1700000001, 'video', 3600000, 1920, 1080, 'mp4', 0,
      null, null, null, '苹果', 2024, 8.1, '["剧情"]', '["日本"]', '["苹果演员"]', '[]',
      'mix/Apple.2024.jpg', null, 'pingguo', 'mix/');
    insV.run('vprune1', 'vlib_prune', 'prune/x.mkv', 'Prune.mkv', 1, now - 50, now - 100, 'video', null, null, null, 'mkv', 0,
      null, null, null, null, null, null, null, null, null, null, null, null, null, 'prune/');
    insV.run('vpf1', 'vlib_prunefolder', 'pf/gone/x.mkv', 'PruneFolder.mkv', 1, now - 50, now - 100, 'video', null, null, null, 'mkv', 0,
      null, null, null, null, null, null, null, null, null, null, null, null, null, 'pf/gone/');
    const insWatch = db.prepare('insert or replace into video_watch (owner_id,item_id,watched_at) values (?,?,?)');
    insWatch.run('admin', 'vmix1', now - 5);
    const insProg = db.prepare('insert or replace into video_progress (item_id,owner_id,position,percent,updated_at) values (?,?,?,?,?)');
    insProg.run('vm2', 'admin', '', 30, 1700004000);
    insProg.run('vm1', 'admin', '', 100, 1700003000);
    insProg.run('vmix1', 'admin', '10s', 10, 1700005000);
    db.close();
  }
}

let videoHomeFixturesDone = false;
function videoHomeFixtures() {
  if (videoHomeFixturesDone) return;
  videoHomeFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    putSyncFile(fsRoot, 'tv/zeta/s01e01.mkv', 'x');
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,series,season,episode,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vzeta1', 'vlib_tv', 'tv/zeta/s01e01.mkv', 'Zeta.Show.S01E01.mkv', 7201, now - 70, now - 1000,
        'video', 'mkv', 'Zeta.Show', 1, 1, 'tv/zeta/');
    const cat = db.prepare('insert or replace into media_catalog (catalog_type,key,payload,item_count,snapshot_at) values (?,?,?,?,?)');
    cat.run('series_title', 'Gap.Show', JSON.stringify('中文缓存剧名'), 1, now);
    cat.run('series_poster', 'Alpha.Show', JSON.stringify('https://img/alpha.jpg'), 1, now);
    cat.run('series_poster', 'Gap.Show', JSON.stringify('https://img/gap.jpg'), 1, now);
    cat.run('series_poster', 'The.Last.of.Us', JSON.stringify('https://img/last.jpg'), 1, now);
    db.close();
  }
}

let videoBrowseFixturesDone = false;
function videoBrowseFixtures() {
  if (videoBrowseFixturesDone) return;
  videoBrowseFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    const files = [
      'br/a.mkv', 'br/pic.jpg', 'br/note.txt',
      'br/sub1/one.mkv', 'br/sub1/extra.txt', 'br/sub2/two.jpg', 'br/onlydir/only.mkv',
    ];
    for (const rel of files) putSyncFile(fsRoot, rel, 'x');
    fs.mkdirSync(path.join(fsRoot, 'br', 'empty'), { recursive: true });
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vlib_browse', '浏览库', 'br', now, 3, 'mixed', 0, 'local', 1, 1, 1);
    db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`)
      .run('vsrc_browse', 'vlib_browse', 'br', now, 'local', 0, 0);
    const ins = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    ins.run('bra1', 'vlib_browse', 'br/a.mkv', 'a.mkv', 11, now - 10, now - 1000, 'video', 'mkv', 'br/', '浏览片A');
    ins.run('brsub1', 'vlib_browse', 'br/sub1/one.mkv', 'one.mkv', 12, now - 20, now - 1000, 'video', 'mkv', 'br/sub1/', null);
    ins.run('bronly', 'vlib_browse', 'br/onlydir/only.mkv', 'only.mkv', 13, now - 30, now - 1000, 'video', 'mkv', 'br/onlydir/', null);
    db.close();
  }
}

let videoOpsFixturesDone = false;
function videoOpsFixtures() {
  if (videoOpsFixturesDone) return;
  videoOpsFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    putSyncFile(fsRoot, 'rmlib/x.mkv', 'x');
    putSyncFile(fsRoot, 'rmlib/p.jpg', 'p');
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vlib_remove', '待删库', 'rmlib', now, 1, 'movie', 0, 'local', 1, 1, 1);
    db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`)
      .run('vsrc_remove', 'vlib_remove', 'rmlib', now, 'local', 0, 0);
    db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vrm1', 'vlib_remove', 'rmlib/x.mkv', 'x.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'rmlib/', null);
    db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,mime,created_at,view_at,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('irm1', 'vlib_remove', 'rmlib/p.jpg', 'p.jpg', now, 2, now, 'image/jpeg', now - 500, 0, 'rmlib/');
    db.prepare(`insert or replace into video_progress (item_id,owner_id,position,percent,updated_at) values (?,?,?,?,?)`)
      .run('vrm1', 'admin', '00:00:10', 50, now);
    db.prepare(`insert or replace into video_watch (owner_id,item_id,watched_at) values (?,?,?)`)
      .run('admin', 'vrm1', now);
    db.prepare(`insert or replace into video_favorites (owner_id,media_type,item_id,created_at) values (?,?,?,?)`)
      .run('admin', 'video', 'vrm1', now);
    db.prepare(`insert or replace into video_collections (id,uid,name,kind,created_at,updated_at,sort_order) values (?,?,?,?,?,?,?)`)
      .run('vcolrm', 'admin', '删除测试合集', 'custom', now, now, 0);
    db.prepare(`insert or replace into video_collection_items (collection_id,item_id,added_at) values (?,?,?)`)
      .run('vcolrm', 'vrm1', now);
    db.prepare(`insert or replace into jp_actor_items (actor_id,item_id) values (?,?)`)
      .run('actorrm', 'vrm1');
    const st = db.prepare(`insert or replace into video_scrape_stats
      (day,total,scraped,unscraped,with_c,with_sub,no_c_no_sub,detail,created_at) values (?,?,?,?,?,?,?,?,?)`);
    st.run('2026-12-23', 10, 4, 6, 2, 3, 5, JSON.stringify([
      { id: 'vlib_movie', name: '电影库', total: 6, scraped: 2, unscraped: 4, noCNoSub: 3, extra: 'x' },
      { id: 'vlib_tv', name: '剧集库', total: 4, scraped: 2, unscraped: 2, noCNoSub: 2 },
    ]), 1766500000000);
    st.run('2026-12-24', 9, 4, 5, 1, 2, 4, 'not json', 1766600000000);
    st.run('2026-12-25', 8, 3, 5, 3, 2, 4, JSON.stringify([
      { id: 'vlib_movie', name: '电影库', total: 5, scraped: 1, unscraped: 4, noCNoSub: 3 },
      { id: 'vlib_tv', name: '剧集库', total: 3, scraped: 2, unscraped: 1, noCNoSub: 1 },
    ]), 1766700000000);
    db.close();
  }
}

let videoDeleteFixturesDone = false;
function videoDeleteFixtures() {
  if (videoDeleteFixturesDone) return;
  videoDeleteFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const delFiles = [
    'del/movie.mkv', 'del/movie.srt', 'del/movie.zh.srt', 'del/movie-poster.jpg', 'del/movie.jpg', 'del/movie.nfo',
    'del/other.mkv', 'del/other.srt',
    'del/perm.mkv', 'del/perm.srt', 'del/perm.jpg',
    'del/keep.mkv',
    'bdel/folder1/one.mkv', 'bdel/folder1/one.srt', 'bdel/folder1/two.jpg', 'bdel/folder1/extra.txt',
    'bdel/note.txt', 'bdel/perm.txt', 'bdel/emptyfolder/raw.txt',
  ];
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    for (const rel of delFiles) putSyncFile(fsRoot, rel, 'x');
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_del', '删除测试库', 'del', now, 6, 'mixed', 0, 'local', 1, 1, 1);
    insLib.run('vlib_bdel', '浏览删除库', 'bdel', now, 2, 'mixed', 0, 'local', 1, 1, 1);
    const insSrc = db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`);
    insSrc.run('vsrc_del', 'vlib_del', 'del', now, 'local', 0, 0);
    insSrc.run('vsrc_bdel', 'vlib_bdel', 'bdel', now, 'local', 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insV.run('vd1', 'vlib_del', 'del/movie.mkv', 'movie.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'del/', null);
    insV.run('vd2', 'vlib_del', 'del/perm.mkv', 'perm.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'del/', null);
    insV.run('vd_other', 'vlib_del', 'del/other.mkv', 'other.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'del/', null);
    insV.run('vd_keep', 'vlib_del', 'del/keep.mkv', 'keep.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'del/', null);
    insV.run('vd3', 'vlib_bdel', 'bdel/folder1/one.mkv', 'one.mkv', 10, now - 5, now - 500, 'video', 'mkv', 'bdel/folder1/', null);
    const insI = db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,mime,created_at,view_at,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insI.run('idimg1', 'vlib_del', 'del/movie.jpg', 'movie.jpg', now, 2, now, 'image/jpeg', now - 500, 0, 'del/');
    insI.run('idimg2', 'vlib_del', 'del/perm.jpg', 'perm.jpg', now, 2, now, 'image/jpeg', now - 500, 0, 'del/');
    insI.run('idimg3', 'vlib_bdel', 'bdel/folder1/two.jpg', 'two.jpg', now, 2, now, 'image/jpeg', now - 500, 0, 'bdel/folder1/');
    db.close();
  }
}

let videoActorFixturesDone = false;
function videoActorFixtures() {
  if (videoActorFixturesDone) return;
  videoActorFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const ins = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name,nfo_actors)
      values (?,?,?,?,?,?,?,?,?,?,?,?)`);
    ins.run('va1', 'vlib_del', 'actors/a1.mkv', 'a1.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null,
      JSON.stringify(['三上悠亜', 'aya ueto', 'あい', '髙橋', 'Ａｙａ']));
    ins.run('va2', 'vlib_del', 'actors/a2.mkv', 'a2.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null,
      JSON.stringify(['三上悠亚', 'Aya Ueto', '山田太郎', 'アイ', '高橋', 'aya']));
    ins.run('va3', 'vlib_del', 'actors/a3.mkv', 'a3.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null,
      '山田太郎, 花子｜aya ueto / 山田太郎');
    ins.run('va4', 'vlib_del', 'actors/a4.mkv', 'a4.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null, '[bad json');
    ins.run('va5', 'vlib_del', 'actors/a5.mkv', 'a5.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null, '   ');
    ins.run('va6', 'vlib_del', 'actors/a6.mkv', 'a6.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'actors/', null,
      JSON.stringify(['heihei', '  ', '']));
    db.close();
  }
}

let videoJpActorFixturesDone = false;
function videoJpActorFixtures() {
  if (videoJpActorFixturesDone) return;
  videoJpActorFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const fav = db.prepare(`insert or replace into video_actor_favorite
      (uid, actor_key, actor_name, created_at) values (?,?,?,?)`);
    fav.run('admin', 'ayaueto', 'aya ueto', now - 200);
    fav.run('admin', '三上悠亚', '三上悠亚', now - 100);
    db.prepare(`insert or replace into video_actor_block
      (uid, actor_key, actor_name, created_at) values (?,?,?,?)`)
      .run('admin', 'ayaueto', 'aya ueto', now - 150);
    db.prepare(`insert or replace into jp_actor_items (actor_id, item_id) values (?,?)`)
      .run('花子', 'vd_keep');
    db.prepare(`delete from media_catalog where catalog_type = 'jp_rank'`).run();
    const cat = db.prepare(`insert or replace into media_catalog
      (catalog_type, key, payload, item_count, snapshot_at) values (?,?,?,?,?)`);
    cat.run('jp_rank', 'movie:daily:fixture', '[]', 0, now);
    cat.run('jp_rank', 'actor:weekly:fixture', '[]', 0, now);
    db.close();
  }
}

let videoJpActorListFixturesDone = false;
function videoJpActorListFixtures() {
  if (videoJpActorListFixturesDone) return;
  videoJpActorListFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('delete from jp_actor_items').run();
    db.prepare('delete from jp_actors').run();
    db.prepare('delete from video_actor_favorite').run();
    db.prepare('delete from video_actor_block').run();
    db.prepare("delete from video_watch where item_id like 'jla%'").run();
    db.prepare("delete from video_favorites where item_id like 'jla%'").run();
    const v = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name,nfo_actors,nfo_genres,
       jp_hot_votes,jp_hot_score,nfo_year,uncensored,is_4k,height,width)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    v.run('jla1', 'vlib_del', 'del/jp/jla1.mkv', 'jla1.mkv', 100, now - 100, now - 100, 'video', 'mkv', 'del/jp/', null, '演员甲', '["剧情","4K"]', 10, 4.5, 2020, 1, 1, 2160, 3840);
    v.run('jla2', 'vlib_del', 'del/jp/jla2.mkv', 'jla2.mkv', 100, now - 200, now - 200, 'video', 'mkv', 'del/jp/', null, '演员甲', '["剧情"]', 5, 4.0, 2019, 0, 0, 1080, 1920);
    v.run('jla3', 'vlib_movie', 'movies/jla3.mkv', 'jla3.mkv', 100, now - 50, now - 50, 'video', 'mkv', 'movies/', null, '演员乙', '["动作"]', 20, 3.0, 2021, 0, 0, 720, 1280);
    v.run('jla4', 'vlib_del', 'del/jp/jla4.mkv', 'jla4.mkv', 100, now - 10, now - 10, 'video', 'mkv', 'del/jp/', null, '演员丙', '["动作"]', 8, 2.0, 2018, 0, 0, 1080, 1920);
    v.run('jla5', 'vlib_del', 'del/jp/jla5.mkv', 'jla5.mkv', 100, now - 20, now - 20, 'video', 'mkv', 'del/jp/', null, '无关联甲', '["剧情"]', 7, 3.5, 2022, 0, 0, 1080, 1920);
    const prof = JSON.stringify({ heightCm: '165.6', weightKg: 50, bust: '88', waist: 60, hip: 90, cup: 'D', birthday: '1990-01-02', birthplace: '东京' });
    const a = db.prepare(`insert or replace into jp_actors
      (id,name,thumb_path,profile,cover_item_id,updated_at,avatar_file) values (?,?,?,?,?,?,?)`);
    a.run('演员甲', '演员甲', 'https://img/a1.jpg', prof, null, now, 'a1.jpg');
    a.run('演员乙', '演员乙', null, null, 'jla3', now, 'a2.jpg');
    a.run('演员丙', '演员丙', null, 'not json', null, now, 'a3.jpg');
    const link = db.prepare('insert or replace into jp_actor_items (actor_id,item_id) values (?,?)');
    link.run('演员甲', 'jla1');
    link.run('演员甲', 'jla2');
    link.run('演员乙', 'jla3');
    link.run('演员丙', 'jla4');
    db.prepare('insert or replace into video_actor_favorite (uid,actor_key,actor_name,created_at) values (?,?,?,?)')
      .run('admin', '演员甲', '演员甲', now - 300);
    db.prepare('insert or replace into video_actor_block (uid,actor_key,actor_name,created_at) values (?,?,?,?)')
      .run('admin', '演员丙', '演员丙', now - 300);
    db.prepare('insert or replace into video_watch (owner_id,item_id,watched_at) values (?,?,?)')
      .run('admin', 'jla2', now);
    db.prepare('insert or replace into video_favorites (owner_id,media_type,item_id,created_at) values (?,?,?,?)')
      .run('admin', 'video', 'jla1', now);
    db.close();
  }
}

let videoDupFixturesDone = false;
function videoDupFixtures() {
  if (videoDupFixturesDone) return;
  videoDupFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const files = [
    'dup/ABF-017-1080p.mkv', 'dup/ABF-017-4K.mkv',
    'dup/db1.mkv', 'dup/db2.mkv', 'dup/db3.mkv',
    'dup/dc1.mkv', 'dup/dc2.mkv', 'dup/dd1.mkv', 'dup/dd2.mkv',
    'dup/XYZ-001-CD1.mkv', 'dup/XYZ-001-CD2.mkv',
    'dup/ACT-100-a.mkv', 'dup/ACT-100-b.mkv',
    'dup/FLG-002-LTX.mkv', 'dup/FLG-002.mp4',
    'dup/Show.S01E01.mkv', 'dup/Show.S01E01.1080p.mkv', 'dup/Show.S01E02.mkv',
  ];
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    for (const rel of files) putSyncFile(fsRoot, rel, 'x');
  }
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vlib_dup', '查重测试库', 'dup', now, 18, 'movie', 0, 'local', 1, 1, 1);
    db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,online_state,sort_order) values (?,?,?,?,?,?,?)`)
      .run('vsrc_dup', 'vlib_dup', 'dup', now, 'local', 0, 0);
    const ins = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,
       nfo_name,nfo_original_name,nfo_imdb_id,nfo_douban_id,code,nfo_year,season,episode,
       duration,width,height,video_codec,nfo_score,nfo_poster,nfo_fanart,nfo_thumb,
       uncensored,chinese_sub,is_4k,hdr10,hdr10plus,hlg,dolby_vision,dolby_atmos,nfo_actors,nfo_source)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const add = (o) => ins.run(
      o.id, 'vlib_dup', o.rel, o.title || o.rel.split('/').pop(), o.size ?? 1000, o.mtime ?? (now - 100),
      now - 500, 'video', o.container || 'mkv', 'dup/',
      o.nfo_name ?? null, o.nfo_original_name ?? null, o.nfo_imdb_id ?? null, o.nfo_douban_id ?? null,
      o.code ?? null, o.nfo_year ?? null, o.season ?? null, o.episode ?? null,
      o.duration ?? null, o.width ?? null, o.height ?? null, o.video_codec ?? 'h264',
      o.nfo_score ?? null, o.nfo_poster ?? null, o.nfo_fanart ?? null, o.nfo_thumb ?? null,
      o.uncensored ?? 0, o.chinese_sub ?? 0, o.is_4k ?? 0, o.hdr10 ?? 0, o.hdr10plus ?? 0,
      o.hlg ?? 0, o.dolby_vision ?? 0, o.dolby_atmos ?? 0, o.nfo_actors ?? null, o.nfo_source ?? null,
    );
    // ABF-017：同番号两份，4K+中字胜出
    add({ id: 'da1', rel: 'dup/ABF-017-1080p.mkv', code: 'ABF-017', nfo_name: 'ABF-017', nfo_year: 2018, width: 1920, height: 1080, duration: 3600000, size: 1000, nfo_score: 8.5, nfo_poster: 'p.jpg', hdr10: 1 });
    add({ id: 'da2', rel: 'dup/ABF-017-4K.mkv', code: 'ABF-017', nfo_name: 'ABF-017', nfo_year: 2018, width: 3840, height: 2160, duration: 3600000, size: 5000, mtime: now - 90, nfo_score: 9, nfo_thumb: 't.jpg', chinese_sub: 1, is_4k: 1, dolby_vision: 1, dolby_atmos: 1 });
    // IMDB + 标题并查集三份，同规格靠创建时间早者胜出
    add({ id: 'db1', rel: 'dup/db1.mkv', nfo_name: 'Shared Movie', nfo_imdb_id: 'tt777', nfo_year: 2022, width: 1920, height: 1080, duration: 1000000, size: 2000 });
    add({ id: 'db2', rel: 'dup/db2.mkv', nfo_name: 'Shared Movie', nfo_imdb_id: 'tt777', nfo_year: 2022, width: 1920, height: 1080, duration: 1000000, size: 2000 });
    add({ id: 'db3', rel: 'dup/db3.mkv', nfo_name: 'Shared Movie', nfo_year: 2022, width: 1920, height: 1080, duration: 1000000, size: 2000 });
    // 同名不同年不并
    add({ id: 'dc1', rel: 'dup/dc1.mkv', nfo_name: 'Same Title', nfo_year: 2020, width: 1920, height: 1080, duration: 1000, size: 100 });
    add({ id: 'dc2', rel: 'dup/dc2.mkv', nfo_name: 'Same Title', nfo_year: 2021, width: 1920, height: 1080, duration: 1000, size: 100 });
    // 括号序号不同不并
    add({ id: 'dd1', rel: 'dup/dd1.mkv', nfo_name: '街拍2023 (55)', width: 1920, height: 1080, duration: 1000, size: 100 });
    add({ id: 'dd2', rel: 'dup/dd2.mkv', nfo_name: '街拍2023 (57)', width: 1920, height: 1080, duration: 1000, size: 100 });
    // 同番号 CD1+CD2 各一份：整组都是建议保留 -> 过滤掉
    add({ id: 'de1', rel: 'dup/XYZ-001-CD1.mkv', code: 'XYZ-001', nfo_name: 'XYZ-001', width: 1920, height: 1080, duration: 1000, size: 100 });
    add({ id: 'de2', rel: 'dup/XYZ-001-CD2.mkv', code: 'XYZ-001', nfo_name: 'XYZ-001', width: 1920, height: 1080, duration: 1000, size: 100 });
    // 演员排除组：中字版胜出；跨写法演员键归一
    add({ id: 'df1', rel: 'dup/ACT-100-a.mkv', code: 'ACT-100', nfo_name: 'ACT-100', width: 1920, height: 1080, duration: 1000, size: 100, nfo_actors: JSON.stringify(['三上悠亜']) });
    add({ id: 'df2', rel: 'dup/ACT-100-b.mkv', code: 'ACT-100', nfo_name: 'ACT-100', width: 1920, height: 1080, duration: 1000, size: 100, chinese_sub: 1, nfo_actors: JSON.stringify(['三上悠亚', 'Aya Ueto']) });
    // 标记测试组：LTX/JP/HDR/Atmos
    add({ id: 'dg1', rel: 'dup/FLG-002-LTX.mkv', code: 'FLG-002', nfo_name: 'FLG-002', width: 1280, height: 720, duration: 1000, size: 100, hdr10: 1 });
    add({ id: 'dg2', rel: 'dup/FLG-002.mp4', container: 'mp4', code: 'FLG-002', nfo_name: 'FLG-002', width: 1920, height: 1080, duration: 1000, size: 100, dolby_atmos: 1 });
    // 电视剧按季集分：E01 两份同组，E02 单独不成组
    add({ id: 'dh1', rel: 'dup/Show.S01E01.mkv', nfo_name: 'Show', nfo_year: 2020, season: 1, episode: 1, width: 1280, height: 720, duration: 1000, size: 100 });
    add({ id: 'dh2', rel: 'dup/Show.S01E01.1080p.mkv', nfo_name: 'Show', nfo_year: 2020, season: 1, episode: 1, width: 1920, height: 1080, duration: 1000, size: 100 });
    add({ id: 'dh3', rel: 'dup/Show.S01E02.mkv', nfo_name: 'Show', nfo_year: 2020, season: 1, episode: 2, width: 1280, height: 720, duration: 1000, size: 100 });
    db.close();
  }
}

let videoLibraryCrudFixturesDone = false;
function videoLibraryCrudFixtures() {
  if (videoLibraryCrudFixturesDone) return;
  videoLibraryCrudFixturesDone = true;
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    fs.mkdirSync(path.join(fsRoot, 'newlib'), { recursive: true });
    fs.mkdirSync(path.join(fsRoot, 'newlib2'), { recursive: true });
  }
}

let videoActorRebuildFixturesDone = false;
function videoActorRebuildFixtures() {
  if (videoActorRebuildFixturesDone) return;
  videoActorRebuildFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('delete from jp_actor_items').run();
    db.prepare('delete from jp_actors').run();
    db.prepare('delete from video_actor_favorite').run();
    db.prepare('delete from video_actor_block').run();
    const lib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    lib.run('vlib_arb', '演员重建库', 'arb', now, 0, 'movie', 0, 'local', 1, 0, 0);
    lib.run('vlib_other', '其他库', 'other', now, 0, 'movie', 0, 'local', 1, 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,nfo_name,nfo_actors)
      values (?,?,?,?,?,?,?,?,?,?,?,?)`);
    insV.run('arb1', 'vlib_arb', 'arb/a1.mkv', 'a1.mkv', 1, now - 5, now - 100, 'video', 'mkv', 'arb/', null,
      JSON.stringify(['三上悠亜', 'aya ueto', ' 三上悠亚 ', '髙橋', 'Ａｙａ']));
    insV.run('arb2', 'vlib_arb', 'arb/a2.mkv', 'a2.mkv', 1, now - 5, now - 200, 'video', 'mkv', 'arb/', null,
      '山田太郎, 花子｜aya ueto / 山田太郎');
    insV.run('arb3', 'vlib_arb', 'arb/a3.mkv', 'a3.mkv', 1, now - 5, now - 300, 'video', 'mkv', 'arb/', null, '[bad json');
    insV.run('arb4', 'vlib_arb', 'arb/a4.mkv', 'a4.mkv', 1, now - 5, now - 400, 'video', 'mkv', 'arb/', null, null);
    insV.run('arb5', 'vlib_arb', 'arb/a5.mkv', 'a5.mkv', 1, now - 5, now - 500, 'video', 'mkv', 'arb/', null, '   ');
    insV.run('arb_other', 'vlib_other', 'other/o1.mkv', 'o1.mkv', 1, now - 5, now - 600, 'video', 'mkv', 'other/', null,
      JSON.stringify(['其他演员']));
    insV.run('arb_img', 'vlib_arb', 'arb/i1.jpg', 'i1.jpg', 1, now - 5, now - 50, 'image', 'jpg', 'arb/', null,
      JSON.stringify(['图像演员']));
    const insA = db.prepare(`insert or replace into jp_actors
      (id,name,thumb_path,profile,updated_at,avatar_file) values (?,?,?,?,?,?)`);
    insA.run('收藏演员', '收藏演员', null, null, now, null);
    insA.run('档案演员', '档案演员', null, JSON.stringify({ heightCm: 170 }), now, null);
    insA.run('孤儿演员', '孤儿演员', null, null, now, null);
    db.prepare('insert or replace into video_actor_favorite (uid,actor_key,actor_name,created_at) values (?,?,?,?)')
      .run('admin', '收藏演员', '收藏演员', now - 100);
    db.close();
  }
}

let videoActorAvatarFixturesDone = false;
function videoActorAvatarFixtures() {
  if (videoActorAvatarFixturesDone) return;
  videoActorAvatarFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('delete from jp_actor_items').run();
    db.prepare('delete from jp_actors').run();
    db.prepare('delete from video_actor_favorite').run();
    db.prepare('delete from video_actor_block').run();
    const insA = db.prepare(`insert or replace into jp_actors
      (id,name,thumb_path,profile,updated_at,avatar_file) values (?,?,?,?,?,?)`);
    insA.run('三上悠亚', '三上 悠亜', 'https://img/a1.jpg',
      JSON.stringify({ heightCm: 165.6, birthday: '1990-01-02', birthplace: '东京' }), now, null);
    insA.run('ayaueto', 'Aya Ueto', null, 'not json', now, 'a2.jpg');
    insA.run('无图演员', '无图演员', 'https://x/actor_unknow.jpg',
      JSON.stringify({ avatarUrl: 'https://cdn/p.png', heightCm: '0', birthday: null, birthplace: 123 }), now, null);
    const link = db.prepare('insert or replace into jp_actor_items (actor_id,item_id) values (?,?)');
    link.run('三上悠亚', 'arb1');
    link.run('三上悠亚', 'arb2');
    link.run('ayaueto', 'arb1');
    db.close();
  }
}

let videoProbeFixturesDone = false;
function videoProbeFixtures() {
  if (videoProbeFixturesDone) return;
  videoProbeFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,host,share,sub_path,unc_path,
       online_state,online_checked_at,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_probe', '探测库', 'smbroot', now, 0, 'movie', 0, 'smb', '127.0.0.1', 'share', '',
      '\\\\127.0.0.1\\share', 0, null, 0, 0);
    insLib.run('vlib_probe_local', '本地探测库', 'localroot', now, 0, 'movie', 0, 'local', null, null, null,
      null, 1, null, 0, 0);
    insLib.run('vlib_probe_nosrc', '无来源行探测库', '\\\\127.0.0.1\\share2', now, 0, 'movie', 0, 'smb',
      '127.0.0.1', 'share2', '', '\\\\127.0.0.1\\share2', 0, null, 0, 0);
    const insSrc = db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,host,share,sub_path,unc_path,online_state,
       online_checked_at,sort_order)
      values (?,?,?,?,?,?,?,?,?,?,?,?)`);
    insSrc.run('vsrc_probe_local', 'vlib_probe', 'localroot', now, 'local', null, null, null, null, 0, null, 0);
    insSrc.run('vsrc_probe_smb', 'vlib_probe', '\\\\127.0.0.1\\share', now, 'smb', '127.0.0.1', 'share', '',
      '\\\\127.0.0.1\\share', 0, null, 1);
    db.close();
  }
}

let videoStreamFixturesDone = false;
function videoStreamFixtures() {
  if (videoStreamFixturesDone) return;
  videoStreamFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,
       scrape_enabled,audio_normalize)
      values (?,?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_stream', '播放测试库', 'stream', now, 0, 'movie', 0, 'local', 1, 0, 0, 1);
    insLib.run('vlib_stream0', '播放测试库0', 'stream', now, 0, 'movie', 0, 'local', 1, 0, 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,
       video_codec,audio_codec,width,height,is_4k,dolby_vision,hdr10,hdr10plus,hlg,dolby_atmos)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const add = (id, lib, rel, vc, ac, w, h, flags) => insV.run(
      id, lib, rel, rel.split('/').pop(), 100, now - 10, now - 500, 'video', 'mkv', 'stream/',
      vc, ac, w, h, flags?.is4k ?? 0, flags?.dv ?? 0, flags?.hdr10 ?? 0,
      flags?.hdr10plus ?? 0, flags?.hlg ?? 0, flags?.atmos ?? 0,
    );
    add('su_norm', 'vlib_stream', 'stream/norm.MKV', 'HEVC', 'EAC3', 3840, 2160, { dv: 1, hdr10: 1 });
    add('su_direct', 'vlib_stream', 'stream/direct.mkv', 'h264', 'aac', 1920, 1080, {});
    add('su_direct0', 'vlib_stream0', 'stream/direct0.mkv', 'h264', 'aac', 1920, 1080, {});
    add('su_edge', 'vlib_stream', 'stream/edge.mkv', null, 'DTS-HD MA', null, 2160, {});
    add('su_atmos', 'vlib_stream', 'stream/atmos.mp4', 'avc1', 'EAC3 Atmos', 1920, 1080, {});
    add('su_mod', 'vlib_stream', 'stream/nodot', 'AV1', 'aac', 1920, 1080, {});
    add('su_hdr', 'vlib_stream', 'stream/hdr.mkv', 'h264', 'truehd', 3840, 2160, { hdr10plus: 1, hlg: 1, atmos: 1 });
    db.close();
  }
}

let videoTrickplayFixturesDone = false;
function videoTrickplayFixtures() {
  if (videoTrickplayFixturesDone) return;
  videoTrickplayFixturesDone = true;
  const crypto = require('crypto');
  const now = Math.floor(Date.now() / 1000);
  const tpKey = (rel, durMs) => {
    const name = path.posix.basename(String(rel).replace(/\\/g, '/'));
    const durSec = Math.round((Number(durMs) || 0) / 1000);
    return crypto.createHash('sha1').update(`${name}|${durSec}|10|320|10x10|v1`).digest('hex').slice(0, 32);
  };
  const writeTp = (dataDir, libId, rel, durMs, index, sprites) => {
    const key = tpKey(rel, durMs);
    const dir = path.join(dataDir, 'trickplay', libId, key);
    fs.mkdirSync(dir, { recursive: true });
    if (index !== undefined) fs.writeFileSync(path.join(dir, 'index.json'), JSON.stringify(index));
    for (const [fname, content] of Object.entries(sprites || {})) {
      fs.writeFileSync(path.join(dir, fname), content);
    }
  };
  const indexWebp = { v: 1, libraryId: 'vlib_tp', intervalMs: 10000, cellW: 320, cellH: 180, cols: 10, rows: 10, count: 12, sprites: 2, ext: 'webp', durationMs: 120000 };
  const indexJpg = { v: 1, libraryId: 'vlib_tp', intervalMs: 10000, cellW: 320, cellH: 180, cols: 10, rows: 10, count: 9, sprites: 1, ext: 'jpg', durationMs: 90000 };
  const indexBad = { v: 2, libraryId: 'vlib_tp', intervalMs: 10000, cellW: 320, cellH: 180, cols: 10, rows: 10, count: 12, sprites: 2, ext: 'webp', durationMs: 120000 };
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?)`)
      .run('vlib_tp', '缩略图库', 'tp', now, 5, 'movie', 0, 'local', 1, 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,duration)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    const add = (id, rel, dur) => insV.run(id, 'vlib_tp', rel, rel.split('/').pop(), 100, now - 10, now - 500, 'video', 'mkv', 'tp/', dur);
    add('tp1', 'tp/movie.mkv', 120000);
    add('tp_short', 'tp/short.mkv', 59999);
    add('tp_bad', 'tp/bad.mkv', 120000);
    add('tp_noidx', 'tp/noidx.mkv', 120000);
    add('tp_jpg', 'tp/jpg.mkv', 90000);
    db.close();
    writeTp(dd, 'vlib_tp', 'tp/movie.mkv', 120000, indexWebp, { 's000.webp': 'webp-zero-data' });
    writeTp(dd, 'vlib_tp', 'tp/jpg.mkv', 90000, indexJpg, { 's000.jpg': 'jpg-zero' });
    writeTp(dd, 'vlib_tp', 'tp/bad.mkv', 120000, indexBad, { 's000.webp': 'webp-zero-data' });
  }
}

let videoSubtitleFixturesDone = false;
function videoSubtitleFixtures() {
  if (videoSubtitleFixturesDone) return;
  videoSubtitleFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const files = {
    'subs/movie.mkv': '0123456789ABCDEF',
    'subs/movie.srt': '1\r\n00:00:01,000 --> 00:00:04,500\r\n<i>Hello</i> &amp; &lt;world&gt; {\\an8}\r\n\r\n2\r\n00:00:05.250 --> 00:00:06.75\r\nLine1\r\nLine2\r\n',
    'subs/movie.ass': '[Script Info]\nTitle: t\n[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:01.00,0:00:03.50,Default,,0,0,0,,{\\an8}Hi there\\NLine2\\hline3\n',
    'subs/movie.en.vtt': 'WEBVTT - x\n\nNOTE skip\n\nid1\n00:00:02.000 --> 00:00:03.000\n<v Bob>Hi</v> &nbsp;there\n',
    'subs/movie.zh.ass': '[Events]\nFormat: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text\nDialogue: 0,0:00:02.00,0:00:04.00,Default,,0,0,0,,中文字幕\n',
    'subs/movie.zh.srt': '1\n00:00:01,000 --> 00:00:02,000\n中文测试\n',
    'subs/movie2.srt': '1\n00:00:01,000 --> 00:00:02,000\nignore\n',
    'subs/other.srt': '1\n00:00:01,000 --> 00:00:02,000\nignore\n',
    'subs/movie.txt': 'not subtitle',
    'subs/big.mkv': 'x',
    'subs/big.srt': Buffer.alloc(5 * 1024 * 1024 + 1, 0x61),
  };
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    for (const [rel, content] of Object.entries(files)) putSyncFile(fsRoot, rel, content);
  }
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into video_libraries
      (id,name,root_path,created_at,items,lib_type,jp_movie,conn_type,host,share,online_state,show_in_home,scrape_enabled)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run('vlib_subs', '字幕测试库', 'subs', now, 4, 'movie', 0, 'local', null, null, 1, 0, 0);
    insLib.run('vlib_subs_off', '离线字幕库', 'smboff', now, 1, 'movie', 0, 'smb', '127.0.0.1', 'off', 0, 0, 0);
    db.prepare(`insert or replace into video_library_sources
      (id,library_id,root_path,created_at,conn_type,host,share,sub_path,online_state,sort_order)
      values (?,?,?,?,?,?,?,?,?,?)`)
      .run('vsrc_subs_off', 'vlib_subs_off', 'smboff', now, 'smb', '127.0.0.1', 'off', '', 0, 0);
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path)
      values (?,?,?,?,?,?,?,?,?,?)`);
    const add = (id, lib, rel) => insV.run(id, lib, rel, rel.split('/').pop(), 16, SYNC_FIXED_MS, now - 500, 'video', 'mkv', 'subs/');
    add('sb1', 'vlib_subs', 'subs/movie.mkv');
    add('sb_big', 'vlib_subs', 'subs/big.mkv');
    add('sb_out', 'vlib_subs', '../outside.mkv');
    add('sb_off', 'vlib_subs_off', 'smboff/movie.mkv');
    db.close();
  }
}

let videoActorAvatarRouteFixturesDone = false;
function videoActorAvatarRouteFixtures() {
  if (videoActorAvatarRouteFixturesDone) return;
  videoActorAvatarRouteFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const avDir = path.join(dd, 'actor-avatars');
    fs.mkdirSync(avDir, { recursive: true });
    for (const [name, content] of [['cached.jpg', 'JPEGDATA'], ['cached.bin', 'BINDATA']]) {
      const p = path.join(avDir, name);
      fs.writeFileSync(p, content);
      fs.utimesSync(p, FIXED_MTIME, FIXED_MTIME);
    }
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare('delete from jp_actor_items').run();
    db.prepare('delete from jp_actors').run();
    const ins = db.prepare(`insert or replace into jp_actors
      (id,name,thumb_path,profile,updated_at,avatar_file,avatar_err) values (?,?,?,?,?,?,?)`);
    ins.run('缓存演员', '缓存演员', null, null, now, 'cached.jpg', null);
    ins.run('未知格式演员', '未知格式演员', null, null, now, 'cached.bin', null);
    ins.run('无图演员', '无图演员', 'https://x/page', null, now, null, null);
    ins.run('缺文件演员', '缺文件演员', null, null, now, 'missing.jpg', null);
    ins.run('冷却演员', '冷却演员', 'https://img.example/a.jpg', null, now, null, now);
    db.close();
  }
}

let videoScrapeOpsFixturesDone = false;
function videoScrapeOpsFixtures() {
  if (videoScrapeOpsFixturesDone) return;
  videoScrapeOpsFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,dir_path,
       nfo_name,nfo_original_name,nfo_year,nfo_score,nfo_overview,nfo_runtime,nfo_release_date,
       nfo_studio,nfo_genres,nfo_regions,nfo_actors,nfo_directors,nfo_poster,nfo_fanart,nfo_thumb,
       nfo_imdb_id,nfo_douban_id,nfo_tmdb_id,nfo_source,match_nfo,nfo_updated_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`)
      .run('sc1', 'vlib_subs', 'subs/movie.mkv', 'sc1.mkv', 16, SYNC_FIXED_MS, now - 500, 'video', 'mkv',
        'subs/', 'Original Name', 'Orig', 2020, 8.5, 'overview', 120, '2020-01-02', 'Studio',
        '["剧情"]', '["日本"]', '["A"]', '["D"]', 'p.jpg', 'f.jpg', 't.jpg', 'tt123', '123',
        55, 'nfo', 1, 100);
    db.close();
  }
}

let videoSubtitleFetchFixturesDone = false;
function videoSubtitleFetchFixtures() {
  if (videoSubtitleFetchFixturesDone) return;
  videoSubtitleFetchFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    putSyncFile(fsRoot, 'sf/movie.mkv', 'x');
    putSyncFile(fsRoot, 'sf/movie.srt', '1\n00:00:01,000 --> 00:00:02,000\nhi\n');
    putSyncFile(fsRoot, 'sf/1080p.mkv', 'x');
  }
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const ins = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,code,match_nfo)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    ins.run('sf1', 'vlib_subs', 'sf/movie.mkv', 'SF Movie', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, 1);
    ins.run('sf_off', 'vlib_smb_off', '//nas/share/offline/sf.mkv', 'SF Offline', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, 1);
    ins.run('sf_notitle', 'vlib_subs', 'sf/1080p.mkv', 'SF NoTitle', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, 1);
    ins.run('sf_excluded', 'vlib_subs', 'sf/excluded.mkv', 'SF Excluded', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, 0);
    db.close();
  }
}

let videoActorProfileFixturesDone = false;
function videoActorProfileFixtures() {
  if (videoActorProfileFixturesDone) return;
  videoActorProfileFixturesDone = true;
  const prof = {
    key: 'testactor', name: 'Test Actor', avatarUrl: null, birthday: '1990年1月2日',
    heightCm: 160, bust: 85, waist: 60, hips: 88, birthplace: '东京',
    source: ['javdb', 'jawiki'], fetchedAt: Date.now() - 1000,
  };
  const hash = crypto.createHash('sha1').update('testactor').digest('hex').slice(0, 20);
  for (const dd of [tsDataDir, rsDataDir]) {
    const dir = path.join(dd, 'jp-actor-cache');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(path.join(dir, `${hash}.json`), JSON.stringify(prof));
  }
}

let videoArtFixturesDone = false;
function videoArtFixtures() {
  if (videoArtFixturesDone) return;
  videoArtFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const [dd, fsRoot] of [[tsDataDir, tsFilesDir], [rsDataDir, rsFilesDir]]) {
    putSyncFile(fsRoot, 'va/poster.mkv', 'x');
    putSyncFile(fsRoot, 'va/poster.jpg', 'ARTPOSTERJPG');
    putSyncFile(fsRoot, 'va/thumb.png', 'ARTPNG');
    putSyncFile(fsRoot, 'va/fanart.jpg', 'ARTFANART');
    putSyncFile(fsRoot, 'va/still/movie.mkv', 'x');
    putSyncFile(fsRoot, 'va/still/movie-thumb.jpg', 'STILLTHUMB');
    putSyncFile(fsRoot, 'va/img-thumb.jpg', 'NFO_STILL');
    putSyncFile(fsRoot, 'va/empty.jpg', Buffer.alloc(0));
    putSyncFile(fsRoot, 'va/art.jpg', 'ARTIMAGE');
    const abs = (rel) => path.join(fsRoot, ...rel.split('/'));
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,container,nfo_poster,nfo_fanart,nfo_thumb)
      values (?,?,?,?,?,?,?,?,?,?,?,?)`);
    insV.run('va_vid_poster', 'vlib_movie', 'va/poster.mkv', 'Art Poster', 1, SYNC_FIXED_MS, now, 'video', 'mkv', abs('va/poster.jpg'), abs('va/fanart.jpg'), abs('va/thumb.png'));
    insV.run('va_vid_thumb', 'vlib_movie', 'va/poster.mkv', 'Art Thumb', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, null, abs('va/thumb.png'));
    insV.run('va_vid_still', 'vlib_movie', 'va/still/movie.mkv', 'Art Still', 1, SYNC_FIXED_MS, now, 'video', 'mkv', abs('va/img-thumb.jpg'), null, null);
    insV.run('va_vid_fanart_fallback', 'vlib_movie', 'va/none/movie.mkv', 'Art Fanart Fallback', 1, SYNC_FIXED_MS, now, 'video', 'mkv', abs('va/poster.jpg'), null, null);
    insV.run('va_vid_remote', 'vlib_movie', 'va/remote.mkv', 'Art Remote', 1, SYNC_FIXED_MS, now, 'video', 'mkv', 'https://img.example/remote.jpg?x=1', null, null);
    insV.run('va_vid_missing_target', 'vlib_movie', 'va/missing.mkv', 'Art Missing Target', 1, SYNC_FIXED_MS, now, 'video', 'mkv', abs('va/nope.jpg'), null, null);
    insV.run('va_vid_empty', 'vlib_movie', 'va/empty.mkv', 'Art Empty', 1, SYNC_FIXED_MS, now, 'video', 'mkv', abs('va/empty.jpg'), null, null);
    insV.run('va_vid_no_art', 'vlib_movie', 'va/none/movie.mkv', 'Art None', 1, SYNC_FIXED_MS, now, 'video', 'mkv', null, null, null);
    insV.run('va_vid_off', 'vlib_smb_off', '//nas/share/offline/art.mkv', 'Art Offline', 1, SYNC_FIXED_MS, now, 'video', 'mkv', 'https://img.example/remote.jpg', null, null);
    const insImg = db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,width,height,mime,created_at,natural_name,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insImg.run('va_img1', 'vlib_mixed', 'va/art.jpg', 'ArtImg', 1700000010, 8, 1700000010000, 1, 1, 'image/jpeg', now, 'art', 'va/');
    insImg.run('va_img_off', 'vlib_mixed', '//nas/share/offline/pic.jpg', 'ArtImgOff', 1700000010, 8, 1700000010000, 1, 1, 'image/jpeg', now, 'pi', 'va/');
    db.close();
  }
}

let videoPosterFixturesDone = false;
function videoPosterFixtures() {
  if (videoPosterFixturesDone) return;
  videoPosterFixturesDone = true;
  const now = Math.floor(Date.now() / 1000);
  const wav = Buffer.alloc(44 + 160);
  wav.write('RIFF', 0);
  wav.writeUInt32LE(36 + 160, 4);
  wav.write('WAVE', 8);
  wav.write('fmt ', 12);
  wav.writeUInt32LE(16, 16);
  wav.writeUInt16LE(1, 20);
  wav.writeUInt16LE(1, 22);
  wav.writeUInt32LE(8000, 24);
  wav.writeUInt32LE(16000, 28);
  wav.writeUInt16LE(2, 32);
  wav.writeUInt16LE(16, 34);
  wav.write('data', 36);
  wav.writeUInt32LE(160, 40);
  for (const fsRoot of [tsFilesDir, rsFilesDir]) {
    putSyncFile(fsRoot, 'vp/cache.mkv', 'x');
    putSyncFile(fsRoot, 'vp/dummy.mkv', 'not a media file');
    putSyncFile(fsRoot, 'vp/pic.png', 'PNGDATA123');
    putSyncFile(fsRoot, 'vp/audio.wav', wav);
  }
  const posterHash = crypto.createHash('sha1').update('vp/cache.mkv:1700000005000').digest('hex').slice(0, 32);
  for (const dd of [tsDataDir, rsDataDir]) {
    const pdir = path.join(dd, 'posters');
    fs.mkdirSync(pdir, { recursive: true });
    fs.writeFileSync(path.join(pdir, `${posterHash}.jpg`), 'CACHEDPOSTERJPG');
  }
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insV = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,size,mtime,created_at,media_type,duration,container)
      values (?,?,?,?,?,?,?,?,?,?)`);
    insV.run('vp_vid_cache', 'vlib_movie', 'vp/cache.mkv', 'Cache Poster', 1, 1700000005000, now, 'video', 12000, 'mkv');
    insV.run('vp_vid_dummy', 'vlib_movie', 'vp/dummy.mkv', 'Dummy Poster', 17, 1700000006000, now, 'video', 1000, 'mkv');
    insV.run('vp_vid_missing', 'vlib_movie', 'vp/missing.mkv', 'Missing Poster', 1, 1700000007000, now, 'video', 1000, 'mkv');
    insV.run('vp_vid_off', 'vlib_smb_off', '//nas/share/offline/x.mkv', 'Offline Poster', 1, 1700000008000, now, 'video', 1000, 'mkv');
    insV.run('vp_vid_wav', 'vlib_movie', 'vp/audio.wav', 'Audio Wav', 204, 1700000009000, now, 'video', 1000, 'wav');
    const insImg = db.prepare(`insert or replace into image_items
      (id,library_id,rel_path,title,taken_at,size,mtime,width,height,mime,created_at,natural_name,dir_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insImg.run('vp_img1', 'vlib_mixed', 'vp/pic.png', 'Pic', 1700000010, 10, 1700000010000, 1, 1, 'image/png', now, 'pic', 'vp/');
    db.close();
  }
}

let videoJpRankFixturesDone = false;
function videoJpRankFixtures() {
  if (videoJpRankFixturesDone) return;
  videoJpRankFixturesDone = true;
  const snapAt = Math.floor(Date.now() / 1000) - 100;
  const movieDaily = [
    { rank: 1, code: 'ABF-017', title: 'Movie A', coverUrl: 'https://img/a.jpg', url: 'https://javdb.com/v/a', score: 8.5, votes: 10, extra: 'x' },
    { rank: 2, code: 'XYZ-001', title: 'Movie B', coverUrl: null, url: null, score: null, votes: null },
    { rank: 3, code: 'NOPE-999', title: 'Movie C', coverUrl: 'http://img/c.jpg', url: 'https://javdb.com/v/c' },
    { rank: 4, code: null, title: 'Movie D', coverUrl: null, url: null },
  ];
  const movieWeekly = [{ rank: 1, code: 'ABF-017', title: 'Weekly A', coverUrl: null, url: null }];
  const movieMonthly = [{ rank: 1, code: null, title: 'Monthly A', coverUrl: null, url: null }];
  const actorDaily = { items: [{ rank: 1, code: 'ACT-1', title: 'Actor A', coverUrl: 'https://img/act.jpg', url: 'https://javdb.com/actors/1', score: null, votes: null }] };
  const actorWeekly = [{ rank: 1, code: 'ABF-017', title: 'Actor Weekly', coverUrl: null, url: null }];
  const actorMonthly = [{ rank: 1, code: 'XYZ-001', title: 'Actor Monthly', coverUrl: null, url: null }];
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const ins = db.prepare(`insert or replace into media_catalog
      (catalog_type, key, payload, item_count, snapshot_at) values (?,?,?,?,?)`);
    const put = (kind, period, payload, count) =>
      ins.run('jp_rank', `${kind}:${period}:https://javdb.com`, JSON.stringify(payload), count, snapAt);
    put('movie', 'daily', movieDaily, movieDaily.length);
    put('movie', 'weekly', movieWeekly, movieWeekly.length);
    put('movie', 'monthly', movieMonthly, movieMonthly.length);
    put('actor', 'daily', actorDaily, actorDaily.items.length);
    put('actor', 'weekly', actorWeekly, actorWeekly.length);
    put('actor', 'monthly', actorMonthly, actorMonthly.length);
    db.close();
  }
}

let musicFixturesDone = false;
function musicFixtures() {
  if (musicFixturesDone) return;
  musicFixturesDone = true;
  const now = 1700000000;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(`insert or replace into music_libraries
      (rowid, id, name, root_path, created_at, last_scan_at, items,
       scan_when_start, scan_when_change, scan_interval_ms, owner_id)
      values (?,?,?,?,?,?,?,?,?,?,?)`);
    insLib.run(1, 'ml1', '主曲库', 'music', now, now + 500, 6, 0, 0, 0, null);
    insLib.run(2, 'ml2', '空库', 'music2', now + 100, null, 0, 0, 1, 0, null);
    const insTrack = db.prepare(`insert or replace into music_tracks
      (rowid, id, library_id, rel_path, title, artist, album, album_artist, genre, track_no,
       year, duration, bitrate, sample_rate, channels, codec, has_cover, size, mtime, created_at, search_pinyin)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const tracks = [
      [1, 'mt1', 'ml1', 'music/albumA/01 - 晴天.flac', '晴天', '周杰伦', '叶惠美', '周杰伦', '流行', 1,
        2003, 269000, 1000, 44100, 'stereo', 'flac', 1, 30000000, now + 1000, now + 100, 'qingtian zhoujielun yehuimei'],
      [2, 'mt2', 'ml1', 'music/albumA/02 - 七里香.flac', '七里香', '周杰伦', '七里香', '周杰伦', '流行', 2,
        2004, 299000, 1000, 44100, 'stereo', 'flac', 1, 31000000, now + 1100, now + 200, 'qilixiang zhoujielun qilixiang'],
      [3, 'mt3', 'ml1', 'music/albumB/01 - 夜曲.mp3', '夜曲', '周杰伦', '十一月的萧邦', '周杰伦', '流行', 1,
        2005, 226000, 320, 44100, 'stereo', 'mp3', 0, 9000000, now + 1200, now + 300, 'yequ zhoujielun shiyiyuedexiaobang'],
      [4, 'mt4', 'ml1', 'music/albumC/01 - Hello.mp3', 'Hello', 'Adele', '25', 'Adele', 'Pop', 1,
        2015, 295000, 320, 44100, 'stereo', 'mp3', 0, 8000000, now + 1300, now + 400, 'hello adele 25'],
      [5, 'mt5', 'ml1', 'music/albumC/02 - Someone Like You.mp3', 'Someone Like You', 'Adele', '21', 'Adele', 'Pop', 2,
        2011, 285000, 320, 44100, 'stereo', 'mp3', 0, 7000000, now + 1400, now + 500, 'someone like you adele 21'],
      [6, 'mt6', 'ml1', 'music/albumD/01 - 晴天 (Live).mp3', '晴天', '周杰伦', '演唱会', '周杰伦', '流行', 1,
        2004, 280000, 320, 44100, 'stereo', 'mp3', 0, 9500000, now + 1500, now + 600, 'qingtian zhoujielun yanchanghui'],
    ];
    for (const t of tracks) insTrack.run(...t);
    const insPl = db.prepare('insert or replace into music_playlists (rowid, id, name, owner_id, created_at, updated_at) values (?,?,?,?,?,?)');
    insPl.run(1, 'pl1', '晨跑歌单', 'admin', now + 2000, now + 2100);
    insPl.run(2, 'pl2', '深夜', 'admin', now + 2200, now + 2200);
    insPl.run(3, 'pl3', '别人的歌单', 'u2', now + 2300, now + 2300);
    const insPi = db.prepare('insert or replace into music_playlist_items (playlist_id, track_id, position, added_at) values (?,?,?,?)');
    insPi.run('pl1', 'mt1', 0, now + 2000);
    insPi.run('pl1', 'mt4', 1, now + 2050);
    insPi.run('pl3', 'mt2', 0, now + 2300);
    const insFav = db.prepare('insert or replace into music_favorites (owner_id, item_id, created_at) values (?,?,?)');
    insFav.run('admin', 'mt1', now + 3000);
    insFav.run('admin', 'mt4', now + 3100);
    insFav.run('u2', 'mt2', now + 3200);
    const insPlay = db.prepare('insert or replace into music_plays (rowid, id, item_id, owner_id, played_at) values (?,?,?,?,?)');
    insPlay.run(1, 'ply1', 'mt1', 'admin', now + 4000);
    insPlay.run(2, 'ply2', 'mt4', 'admin', now + 4200);
    insPlay.run(3, 'ply3', 'mt1', 'admin', now + 4300);
    insPlay.run(4, 'ply4', 'mt2', 'u2', now + 4400);
    const insCol = db.prepare('insert or replace into music_collections (rowid, id, owner_id, name, paths, created_at, updated_at) values (?,?,?,?,?,?,?)');
    insCol.run(1, 'col1', 'admin', '周杰伦合集', '["music/albumA","music/albumB"]', now + 5000, now + 5000);
    insCol.run(2, 'col2', 'admin', '空合集', '["music/nope"]', now + 5100, now + 5100);
    insCol.run(3, 'col3', 'u2', 'u2合集', '["music/albumC"]', now + 5200, now + 5200);
    db.close();
  }
  for (const rootDir of [tsFilesDir, rsFilesDir]) {
    const dir = path.join(rootDir, 'music', 'albumA');
    fs.mkdirSync(dir, { recursive: true });
    fs.writeFileSync(
      path.join(dir, '01 - 晴天.lrc'),
      '[ti:晴天]\n[ar:周杰伦]\n[offset:-50]\n[00:01.00]故事的小黄花\n[00:05.50]从出生那年就飘着\n[00:10]\n纯文本旁白\n',
      'utf8',
    );
  }
}
let ptFixturesDone = false;
function ptFixtures() {
  if (ptFixturesDone) return;
  ptFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    for (const t of ['pt_sites', 'pt_subscriptions', 'pt_rules', 'pt_downloads', 'pt_candidates']) db.prepare(`delete from ${t}`).run();
    db.prepare("delete from config where key like 'pt.%'").run();
    db.prepare('insert or replace into video_libraries (id,name,root_path,created_at,lib_type) values (?,?,?,?,?)').run('libEsc', '越界库', '../escape', 1700000000, 'movie');
    const insSite = db.prepare(`insert or replace into pt_sites
      (id,name,base_url,kind,cookie_enc,api_key_enc,ua,enabled,priority,timeout_ms,download_client,created_at,updated_at,last_test_at,last_test_status,last_test_message,rss_url)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insSite.run('pts_mt', 'M-Team 测试', 'https://mteam.invalid/api', 'mteam', null, null, null, 1, 10, 12000, 'transmission', 1700000001, 1700000001, null, null, null, null);
    insSite.run('pts_html', 'Nexus 测试', 'https://nexus.invalid', 'nexusphp', null, null, 'UA-X', 1, 20, 8000, 'transmission', 1700000002, 1700000002, null, null, null, null);
    insSite.run('pts_disabled', '停用站', 'https://off.invalid', 'nexusphp', 'cookie-secret', 'key-secret', null, 0, 30, 12000, 'transmission', 1700000003, 1700000004, 1700000099, 'ok', '历史测试', 'https://off.invalid/rss');
    const insSub = db.prepare(`insert or replace into pt_subscriptions
      (id,uid,media_title,media_year,season,quality,hdr,audio_langs_json,resolution_order_json,min_seeders,max_size_bytes,excluded_keywords_json,enabled,last_run_at,last_result,created_at,updated_at,media_id,media_type,rule_id,poster_path,library_id)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insSub.run('ps_seed1', 'admin', '沙丘', '2021', 0, '1080p', 'all', '["zh"]', '[]', 4, 0, '[]', 1, 1700000020, 'no_candidate', 1700000021, 1700000022, 438631, 'movie', 'pr_seed1', '/p.jpg', null);
    const insRule = db.prepare(`insert or replace into pt_rules
      (id,uid,name,enabled,priority,quality,hdr,resolution_order_json,audio_langs_json,min_seeders,max_size_bytes,excluded_keywords_json,created_at,updated_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insRule.run('pr_seed1', 'admin', '规则一', 1, 50, '1080p', 'hdr', '["1080p","2160p"]', '["zh","en"]', 5, 5000000000, '["cam","ts"]', 1700000010, 1700000011);
    db.prepare(`insert or replace into pt_candidates
      (rowid,site_id,torrent_id,info_hash,title,size_bytes,seeders,leechers,resolution,published_at,download_url,detail_url,last_seen_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`).run(777, 'pts_seed', 't2', 'HASH2', '示例种子', 123456789, 12, 3, '1080p', '2026-01-01 00:00:00', 'https://example.invalid/t2.torrent', null, 1700000000);
    const insDl = db.prepare(`insert or replace into pt_downloads
      (id,uid,subscription_id,site_id,torrent_id,title,download_url,status,message,created_at,info_hash,candidate_id,rss_entry_id,idempotency_key,torrent_name,media_id,media_type,library_id,save_path,completed_at,scanned_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insDl.run('pd_seed1', 'admin', null, 'pts_html', 't1', '下载片一', null, 'queued', null, 1, null, null, null, null, null, 102, 'movie', null, null, null, null);
    insDl.run('pd_seed2', 'admin', null, 'pts_seed', 't2', '下载片二', 'https://example.invalid/t2.torrent', 'added', '已添加', 1700000100, 'HASH2', '777', null, 'ih:hash2', 'Seed.Name.2024.1080p', 550, 'tv', 'libA', 'tv/x', null, null);
    db.close();
  }
}
let blogOfflineFixturesDone = false;
function blogOfflineFixtures() {
  if (blogOfflineFixturesDone) return;
  blogOfflineFixturesDone = true;
  const crypto = require('crypto');
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const toPosix = (p) => String(p).replace(/\\/g, '/');
  const sha1 = (s) => crypto.createHash('sha1').update(s).digest('hex');
  const sha256 = (b) => crypto.createHash('sha256').update(b).digest('hex');
  const sides = [
    { dd: tsDataDir, files: tsFilesDir },
    { dd: rsDataDir, files: rsFilesDir },
  ];
  const artData = Buffer.from('OFFLINEDATA0123456789');
  const artCachedData = Buffer.from('CACHEDARTIFACTDATA');
  const audioEp = Buffer.from('FAKEAUDIO123');
  for (const { dd, files } of sides) {
    const rootDir = path.join(dd, 'blogtest');
    fs.mkdirSync(path.join(rootDir, 'sub', 'deep'), { recursive: true });
    fs.writeFileSync(path.join(rootDir, '01-intro.mp3'), 'fake-mp3-1');
    fs.writeFileSync(path.join(rootDir, '01-intro.jpg'), 'fake-jpg');
    fs.writeFileSync(path.join(rootDir, '02-两首.flac'), 'fake-flac-2');
    fs.writeFileSync(path.join(rootDir, 'notes.txt'), 'ignore me');
    fs.writeFileSync(path.join(rootDir, 'todelete.mp3'), 'delete me');
    fs.writeFileSync(path.join(rootDir, 'sub', '03-sub.m4a'), 'fake-m4a');
    fs.writeFileSync(path.join(rootDir, 'sub', '03-sub.png'), 'fake-png');
    fs.writeFileSync(path.join(rootDir, 'sub', 'deep', '04-deep.oga'), 'deep-ogg');
    fs.mkdirSync(path.join(dd, 'other'), { recursive: true });
    // 音频 / 产物文件
    fs.mkdirSync(path.join(dd, 'blog'), { recursive: true });
    fs.writeFileSync(path.join(dd, 'blog', 'ep-seed-1.mp3'), audioEp);
    fs.mkdirSync(path.join(dd, 'offline', 'artifacts', 'cache_a1'), { recursive: true });
    fs.writeFileSync(path.join(dd, 'offline', 'artifacts', 'cache_a1', 'video.mp4'), artData);
    fs.mkdirSync(path.join(dd, 'offline', 'artifacts', 'cache_orig'), { recursive: true });
    fs.writeFileSync(path.join(dd, 'offline', 'artifacts', 'cache_orig', 'video.mkv'), artCachedData);
    fs.mkdirSync(path.join(files, 'offlib'), { recursive: true });
    fs.writeFileSync(path.join(files, 'offlib', 'movie.mkv'), 'movie-bytes');
    const rootPosix = toPosix(rootDir);
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    for (const t of ['blog_episodes', 'blog_translations', 'blog_llm_usage', 'blog_local_sources', 'blog_collections', 'blog_collection_items', 'blog_local_progress', 'offline_jobs', 'offline_artifacts', 'video_items', 'video_libraries', 'video_library_sources']) {
      try { db.prepare(`delete from ${t}`).run(); } catch { /* ignore */ }
    }
    try { db.prepare("delete from config where key like 'system.settings%'").run(); } catch { /* ignore */ }
    try { db.prepare("delete from tasks where id in ('task-failed-1')").run(); } catch { /* ignore */ }
    const counts = JSON.stringify({ domesticGeneral: 0, worldGeneral: 0, domesticTech: 0, worldTech: 0, domesticAi: 0, worldAi: 0, domesticFinance: 0, worldFinance: 0 });
    db.prepare(`insert or replace into blog_settings
      (id, voice, speed, counts_json, plan_hour, plan_minute, plan_enabled, api_provider, api_key, api_base, api_model, last_plan_date, updated_at, tts_engine)
      values (1,'default',1.0,?,4,0,0,'deepseek','','https://api.deepseek.com','deepseek-flash',null,1700000000,'local')`).run(counts);
    const insEp = db.prepare(`insert or replace into blog_episodes
      (id,title,voice,speed,duration_sec,size_bytes,item_count,parts,done_parts,status,error,script,sections_json,headlines_json,created_at,finished_at,news_json)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insEp.run('ep-seed-1', '测试期一', 'default', 1.0, 12.5, 2048, 2, 3, 3, 'done', null,
      '大家好，欢迎收听今天的新闻。', '["国内科技","国际 AI"]', '["标题A","标题B"]', 1700000100, 1700000120,
      JSON.stringify([{ category: '国内科技', title: '标题A', link: 'https://example.com/a', source: '源A' }, { category: '国际 AI', title: '标题B', link: '', source: '源B' }]));
    insEp.run('ep-seed-2', '老期次', 'warm', 1.25, 0, 0, 0, 0, 0, 'failed', '服务重启，生成中断', '', '[]', '["旧闻一","旧闻二"]', 1700000050, 1700000060, 'bad-json');
    insEp.run('ep-seed-3', '进行中', 'default', 1.0, 0, 0, 0, 2, 1, 'done', null, '', '[]', '[]', 1700000200, null, '[]');
    db.prepare(`insert or replace into blog_local_sources (id,owner_id,name,path,created_at,updated_at) values (?,?,?,?,?,?)`).run('bs_seed1', 'admin', '测试目录', rootPosix, 1700000001, 1700000002);
    db.prepare(`insert or replace into blog_local_sources (id,owner_id,name,path,created_at,updated_at) values (?,?,?,?,?,?)`).run('bs_seed2', 'admin', '其他目录', toPosix(path.join(dd, 'other')), 1700000003, 1700000004);
    db.prepare(`insert or replace into blog_collections (id,owner_id,name,description,created_at,updated_at) values (?,?,?,?,?,?)`).run('bc_seed1', 'admin', '合集一', '描述', 1700000300, 1700000301);
    const insCi = db.prepare(`insert or replace into blog_collection_items (id,collection_id,owner_id,path,title,position,created_at) values (?,?,?,?,?,?,?)`);
    insCi.run('bci_1', 'bc_seed1', 'admin', rootPosix + '/01-intro.mp3', '01-intro', 1, 1700000310);
    insCi.run('bci_2', 'bc_seed1', 'admin', rootPosix + '/02-两首.flac', '02-两首', 2, 1700000311);
    const insPr = db.prepare(`insert or replace into blog_local_progress (owner_id,path,position_ms,duration_ms,listened,updated_at) values (?,?,?,?,?,?)`);
    insPr.run('admin', rootPosix + '/01-intro.mp3', 5000, 100000, 1, 1700000400);
    insPr.run('admin', rootPosix + '/02-两首.flac', 1200, 60000, 0, 1700000405);
    // 离线下载 fixtures
    db.prepare(`insert or replace into video_libraries (id,name,root_path,created_at,lib_type,conn_type,online_state,audio_normalize) values (?,?,?,?,?,?,?,?)`)
      .run('vlib_off', '离线测试库', 'offlib', 1700000000, 'movie', 'local', 1, 1);
    db.prepare(`insert or replace into video_library_sources (id,library_id,root_path,conn_type,online_state,created_at) values (?,?,?,?,?,?)`)
      .run('vsrc_off_smb', 'vlib_off', 'smb://nas/share', 'smb', 0, 1700000000);
    const insVi = db.prepare(`insert or replace into video_items
      (id,library_id,rel_path,title,duration,width,height,video_codec,audio_codec,container,has_subtitle,size,mtime,created_at,series,season,episode,media_type)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insVi.run('voff_1', 'vlib_off', 'offlib/movie.mkv', '离线电影', 120000, 1920, 1080, 'h264', 'aac', 'mkv', 1, 500000000, 1700000000, 1700000000, null, null, null, 'movie');
    insVi.run('voff_missing', 'vlib_off', 'offlib/missing.mkv', '缺失电影', 60000, 1280, 720, 'h264', 'aac', 'mp4', 0, 1000000, 1700000000, 1700000000, null, null, null, 'movie');
    insVi.run('voff_smb', 'vlib_off', 'smb://nas/share/a.mkv', 'SMB 离线', 60000, 1280, 720, 'h264', 'aac', 'mp4', 0, 1000000, 1700000000, 1700000000, null, null, null, 'movie');
    const insArt = db.prepare(`insert or replace into offline_artifacts
      (id,cache_key,rel_path,size,sha256,etag,mime,width,height,duration,video_codec,audio_codec,bitrate,container,state,ref_count,created_at,last_hit_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insArt.run('art_seed1', 'cache_a1', 'offline/artifacts/cache_a1/video.mp4', artData.length, sha256(artData), 'W/"seed-etag-1"', 'video/mp4', 1920, 1080, 120000, 'h264', 'aac', 3000, 'mp4', 'active', 1, 1700000500, now - 2 * 86400 - 100);
    insArt.run('art_seed2', 'cache_a2', 'offline/artifacts/cache_a2/video.mp4', 10, 'sha-missing', 'W/"seed-etag-2"', 'video/mp4', 1280, 720, 60000, 'h264', 'aac', 2000, 'mp4', 'active', 0, 1700000500, now - 3 * 86400);
    insArt.run('art_seed3', 'cache_a3', 'offline/artifacts/cache_a3/video.mp4', 10, 'sha-del', 'W/"seed-etag-3"', 'video/mp4', 1280, 720, 60000, 'h264', 'aac', 2000, 'mp4', 'active', 0, 1700000500, now - 3 * 86400);
    const cachedKey = sha1('voff_1|original|0|0|0|0|none|mkv').slice(0, 24);
    insArt.run('art_cached', cachedKey, 'offline/artifacts/cache_orig/video.mkv', artCachedData.length, sha256(artCachedData), 'W/"cached-etag"', 'video/x-matroska', 1920, 1080, 120000, 'h264', 'aac', 3000, 'mkv', 'active', 0, 1700000500, now - 4 * 86400);
    const specDone = JSON.stringify({ preset: '1080p_3m', codec: 'h265', height: 1080, videoKbps: 3000, audioKbps: 128, audioIndex: 0, container: 'mp4', subtitleMode: 'none' });
    const insJob = db.prepare(`insert or replace into offline_jobs
      (id,task_id,item_id,library_id,series_key,cache_key,spec,operation,idempotency_key,artifact_id,state,progress,error,created_at,updated_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insJob.run('job_seed_done', '', 'voff_1', 'vlib_off', null, 'cache_a1', specDone, 'create', 'idem-1', 'art_seed1', 'ready', 100, null, 1700000501, 1700000600);
    insJob.run('job_seed_orphan', 'task-missing-1', 'voff_1', 'vlib_off', null, 'cache_x', '{}', 'create', null, null, 'queued', 0, null, 1700000502, 1700000502);
    insJob.run('job_seed_orphan2', 'task-failed-1', 'voff_1', 'vlib_off', null, 'cache_y', '{}', 'create', null, null, 'transcoding', 10, null, 1700000503, 1700000503);
    insJob.run('job_seed_canceled', '', 'voff_1', 'vlib_off', null, 'cache_z', '{}', 'create', null, null, 'canceled', 0, 'canceled', 1700000504, 1700000504);
    insJob.run('job_seed_lost', '', 'voff_1', 'vlib_off', null, 'cache_a2', '{}', 'create', null, 'art_seed2', 'ready', 100, null, 1700000505, 1700000505);
    insJob.run('job_seed_tr', '', 'voff_1', 'vlib_off', null, 'cache_z', '{}', 'create', null, null, 'transcoding', 5, null, 1700000499, 1700000499);
    db.prepare(`insert or replace into tasks (id,type,payload,state,priority,attempts,max_attempts,progress,error,created_at) values (?,?,?,?,?,?,?,?,?,?)`)
      .run('task-failed-1', 'offline.encode', '{}', 'failed', 9, 1, 1, 0, 'boom', 1700000503);
    db.close();
  }
}

let photoFixturesDone = false;
function photoFixtures() {
  if (photoFixturesDone) return;
  photoFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const sides = [
    { dd: tsDataDir, files: tsFilesDir },
    { dd: rsDataDir, files: rsFilesDir },
  ];
  let PNG = PNG_1X1;
  for (const { dd, files } of sides) {
    for (const d of ['photos/sub', 'photos/sub2', 'photos/copy', 'newlib', 'newlib2', 'scansrc', 'other']) {
      fs.mkdirSync(path.join(files, d), { recursive: true });
    }
    fs.writeFileSync(path.join(files, 'photos/sub2/c.png'), PNG);
    fs.writeFileSync(path.join(files, 'scansrc/IMG_20240102_123456.jpg'), 'fakejpeg');
    fs.writeFileSync(path.join(files, 'newlib/.keep'), '');
    fs.writeFileSync(path.join(files, 'newlib2/.keep'), '');
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    for (const t of [
      'photo_phash_groups', 'photo_cleanup_items', 'photo_cleanup_batches', 'photo_delete_batches',
      'photo_smart_rules', 'photo_albums', 'photo_album_items', 'photo_item_user_state', 'photo_deleted_fp',
      'photo_embeddings', 'photo_ocr', 'photo_scenes', 'photo_activities', 'photo_faces', 'photo_face_clusters',
      'photo_libraries', 'photo_library_shares', 'photo_items',
    ]) {
      try { db.prepare(`delete from ${t}`).run(); } catch { /* ignore */ }
    }
    const insLib = db.prepare(`insert into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`);
    insLib.run('plib1', '照片库', 'photos', 1700000000, null, 6, 'admin');
    insLib.run('plib_scan', '扫描源', 'scansrc', 1700000010, null, 0, 'admin');
    insLib.run('plib_other', '别人的库', 'other', 1700000020, null, 1, 'u2');
    const insItem = db.prepare(`insert into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,media_kind,media_ver)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insItem.run('p1', 'plib1', 'photos/a.jpg', 1700000100, 100, 1700000100000, 10, 10, 'image/jpeg', now - 10, 'a'.repeat(32), 'image', 3);
    insItem.run('p2', 'plib1', 'photos/b.jpg', 1700000200, 110, 1700000200000, 11, 11, 'image/jpeg', now - 10, 'd'.repeat(32), 'image', 3);
    insItem.run('p3', 'plib1', 'photos/sub/c.png', 1700000300, 200, 1700000300000, 1, 1, 'image/png', now - 10, 'b'.repeat(32), 'image', 3);
    insItem.run('p4', 'plib1', 'photos/sub2/c.png', 1700000400, 200, 1700000400000, 1, 1, 'image/png', now - 10, null, 'image', 3);
    insItem.run('p5', 'plib1', 'photos/IMG_20230102_030405.jpg', 1700000500, 300, 1700000500000, 30, 20, 'image/jpeg', now - 10, 'c'.repeat(32), 'image', 3);
    insItem.run('p8', 'plib1', 'photos/copy/dup.jpg', 1700000250, 300, 1700000250000, 30, 20, 'image/jpeg', now - 10, 'c'.repeat(32), 'image', 3);
    insItem.run('p7', 'plib1', 'photos/hidden.jpg', 1700000150, 60, 1700000150000, 5, 5, 'image/jpeg', now - 10, 'f'.repeat(32), 'image', 3);
    insItem.run('p6', 'plib_other', 'other/x.jpg', 1700000600, 50, 1700000600000, 4, 4, 'image/jpeg', now - 10, 'e'.repeat(32), 'image', 3);
    const insState = db.prepare(`insert into photo_item_user_state (owner_id,item_id,favorite,in_trash,deleted_at,delete_batch_id,removed,updated_at) values (?,?,?,?,?,?,?,?)`);
    insState.run('admin', 'p1', 1, 0, null, null, 0, 1700000001);
    insState.run('admin', 'p2', 0, 1, 1700001000, 'db1', 0, 1700001000);
    insState.run('admin', 'p7', 0, 0, null, null, 1, 1700001000);
    db.prepare(`insert into photo_delete_batches (id,owner_id,kind,item_count,created_at) values (?,?,?,?,?)`)
      .run('db1', 'admin', 'delete', 1, 1700001000);
    db.prepare(`insert into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`).run('p1', '海滩', 0.9, 1700000001);
    db.prepare(`insert into photo_activities (photo_id,label,score,updated_at) values (?,?,?,?)`).run('p2', '游泳', 0.5, 1700000001);
    db.prepare(`insert into photo_ocr (photo_id,text,updated_at) values (?,?,?)`).run('p1', '票号 12345', 1700000001);
    const vec = (arr) => Buffer.from(new Float32Array(arr).buffer);
    db.prepare(`insert into photo_embeddings (photo_id,dim,vec,updated_at) values (?,?,?,?)`).run('p1', 2, vec([1, 0]), 1700000001);
    db.prepare(`insert into photo_embeddings (photo_id,dim,vec,updated_at) values (?,?,?,?)`).run('p3', 2, vec([1, 0.1]), 1700000001);
    db.prepare(`insert into photo_embeddings (photo_id,dim,vec,updated_at) values (?,?,?,?)`).run('p5', 2, vec([-1, 0]), 1700000001);
    db.prepare(`insert into photo_embeddings (photo_id,dim,vec,updated_at) values (?,?,?,?)`).run('p8', 2, vec([0, 1]), 1700000001);
    db.prepare(`insert into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`)
      .run('cl1', '小明', 1, 'p3', Buffer.from([0, 0, 0, 0]), 1700000001, 1700000001, 'f1', 0);
    db.prepare(`insert into photo_faces (id,photo_id,emb,cluster_id,score,created_at,box_left,box_top,box_width,box_height,img_width,img_height) values (?,?,?,?,?,?,?,?,?,?,?,?)`)
      .run('f1', 'p3', Buffer.from([0, 1, 2, 3]), 'cl1', 0.9, 1700000001, 0, 0, 10, 10, 100, 100);
    db.prepare(`insert into photo_phash_groups (id,owner_id,leader_id,member_ids,distance,created_at) values (?,?,?,?,?,?)`)
      .run('pg_seed1', 'admin', 'p8', JSON.stringify(['p5', 'p8']), 2, 1700000001);
    db.prepare(`insert into photo_albums (id,name,owner_id,created_at,updated_at,description,cover_item_id,sort_order,rules_json) values (?,?,?,?,?,?,?,?,?)`)
      .run('palb1', '旅行', 'admin', 1700000000, 1700000001, '简介', 'p3', 5, '[]');
    db.prepare(`insert into photo_album_items (album_id,item_id,added_at) values (?,?,?)`).run('palb1', 'p1', 100);
    db.prepare(`insert into photo_album_items (album_id,item_id,added_at) values (?,?,?)`).run('palb1', 'p3', 200);
    db.prepare(`insert into photo_smart_rules (id,owner_id,name,conditions,created_at,updated_at) values (?,?,?,?,?,?)`)
      .run('sr1', 'admin', '海滩规则', JSON.stringify({ scene: '海滩' }), 1700000001, 1700000002);
    db.close();
  }
}

let photoAiFixturesDone = false;
function photoAiFixtures() {
  if (photoAiFixturesDone) return;
  photoAiFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const sides = [
    { dd: tsDataDir, files: tsFilesDir },
    { dd: rsDataDir, files: rsFilesDir },
  ];
  for (const { dd, files } of sides) {
    fs.mkdirSync(path.join(files, 'ai'), { recursive: true });
    for (const n of ['ai1.jpg', 'ai2.jpg', 'ai3.jpg']) {
      fs.writeFileSync(path.join(files, 'ai', n), 'fakejpeg');
    }
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    ).run('plib_ai', 'AI库', 'ai', 1700000030, null, 3, 'admin');
    const insItem = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,media_kind,media_ver,ai_done_mask,labels_locked)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, name, taken, locked) =>
      insItem.run(id, 'plib_ai', `ai/${name}`, taken, 8, taken * 1000, 1000, 1000, 'image/jpeg', now - 10, null, 'image', 3, 0, locked);
    mk('ai1', 'ai1.jpg', 1700000700, 0);
    mk('ai2', 'ai2.jpg', 1700000701, 0);
    mk('ai3', 'ai3.jpg', 1700000702, 1);
    db.close();
  }
}

let photoBackupFixturesDone = false;
function photoBackupFixtures() {
  if (photoBackupFixturesDone) return;
  photoBackupFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'bak'), { recursive: true });
    fs.writeFileSync(path.join(files, 'bak', 'a.jpg'), BACKUP_CONTENT);
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    ).run('plib_bak', '备份库', 'bak', 1700000040, null, 1, 'admin');
    db.prepare(
      `insert or replace into photo_items
       (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked)
       values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`,
    ).run(
      'pb1',
      'plib_bak',
      'bak/a.jpg',
      1700000800,
      BACKUP_CONTENT.length,
      1700000800000,
      100,
      100,
      'image/jpeg',
      now - 5,
      null,
      0,
      'image',
      3,
      0,
      0,
    );
    const insFp = db.prepare(
      `insert into photo_deleted_fp (owner_id,size,orig_size,content_md5,created_at) values (?,?,?,?,?)`,
    );
    insFp.run('admin', 888, 0, DEAD_X_MD5, now);
    insFp.run('admin', 777, 0, '', now);
    db.close();
  }
}

let captionsFixturesDone = false;
function captionsFixtures() {
  if (captionsFixturesDone) return;
  captionsFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    for (const d of ['capsrc', 'scansrc', 'photos', 'ai', 'bak']) {
      fs.mkdirSync(path.join(files, d), { recursive: true });
    }
    fs.mkdirSync(path.join(files, 'capsrc', '.colanas_ai'), { recursive: true });
    const lines = [
      JSON.stringify({
        md5: CAP_ONE_MD5,
        caption: '  一只猫在晒太阳  ',
        tags: ['猫', '宠物', '猫', ''],
        activity: '散步、晒太阳',
        text: 'HELLO',
        model: 'm1',
        promptVer: 'v2',
      }),
      '{bad json',
      JSON.stringify({ md5: CAP_ONE_MD5, caption: '  ' }),
      JSON.stringify({ md5: 'f'.repeat(32), caption: '无主描述' }),
      JSON.stringify({ id: 'cap2', caption: '按 id 匹配', tags: ['风景'] }),
      '',
    ];
    fs.writeFileSync(
      path.join(files, 'capsrc', '.colanas_ai', 'captions.jsonl'),
      lines.join('\n'),
      'utf8',
    );
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    ).run('plib_cap', '描述库', 'capsrc', 1700000050, null, 5, 'admin');
    const insItem = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, rel, md5, media, size) =>
      insItem.run(id, 'plib_cap', rel, 1700000900, size, 1700000900000, 100, 100, media === 'video' ? 'video/mp4' : 'image/jpeg', now - 4, md5, size, media, 3, 0, 0);
    mk('cap1', 'capsrc/c1.jpg', CAP_ONE_MD5, 'image', 7);
    mk('cap2', 'capsrc/c2.jpg', CAP_TWO_MD5, 'image', 7);
    mk('cap3', 'capsrc/old/c3.jpg', CAP_OLD_MD5, 'image', 7);
    mk('cap4', 'capsrc/c4.mp4', CAP_VID_MD5, 'video', 9);
    mk('cap5', 'capsrc/c5.jpg', null, 'image', 7);
    db.prepare(
      `insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('cap1', '旧场景', 0.5, 1700000000);
    db.prepare(
      `insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('cap2', '旧场景二', 0.4, 1700000000);
    db.prepare(
      `insert or replace into photo_scene_tags (photo_id,label,score,gate,updated_at) values (?,?,?,?,?)`,
    ).run('cap1', '旧标签', 0.4, 'confident', 1700000000);
    db.prepare(
      `insert or replace into photo_activities (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('cap1', '旧活动', 0.3, 1700000000);
    db.close();
  }
}

let uploadLiveFixturesDone = false;
function uploadLiveFixtures() {
  if (uploadLiveFixturesDone) return;
  uploadLiveFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const fixed = new Date(1700000500000);
  const pattern = Buffer.from('0123456789'.repeat(10));
  const mov = Buffer.alloc(33000, 'z');
  mov.write('MOV1', 0, 'ascii');
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'upsrc'), { recursive: true });
    fs.mkdirSync(path.join(files, 'live'), { recursive: true });
    for (const n of ['motion.jpg', 'offset.jpg', 'badsize.jpg']) {
      fs.writeFileSync(path.join(files, 'live', n), pattern);
    }
    fs.writeFileSync(path.join(files, 'live', 'apple.heic'), Buffer.from('apple-still'.repeat(5)));
    fs.writeFileSync(path.join(files, 'live', 'apple.mov'), mov);
    for (const n of ['motion.jpg', 'offset.jpg', 'badsize.jpg', 'apple.heic', 'apple.mov']) {
      const p = path.join(files, 'live', n);
      fs.utimesSync(p, fixed, fixed);
    }
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const insLib = db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    );
    insLib.run('plib_up', '上传库', 'upsrc', 1700000060, null, 0, 'admin');
    insLib.run('plib_live', '动态库', 'live', 1700000070, null, 4, 'admin');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,live_kind,live_size,live_offset,live_path)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, rel, size, mime, kind, liveSize, liveOffset) =>
      ins.run(
        id,
        'plib_live',
        rel,
        1700000600,
        size,
        1700000500000,
        100,
        100,
        mime,
        now - 2,
        null,
        0,
        'image',
        3,
        0,
        0,
        kind,
        liveSize,
        liveOffset,
        null,
      );
    mk('lv_motion', 'live/motion.jpg', 100, 'image/jpeg', 'motion', 60, null);
    mk('lv_offset', 'live/offset.jpg', 100, 'image/jpeg', 'motion', 30, 10);
    mk('lv_apple', 'live/apple.heic', 60, 'image/heic', 'apple', null, null);
    mk('lv_badsize', 'live/badsize.jpg', 100, 'image/jpeg', 'motion', 1000, null);
    db.close();
  }
}

let geoFixturesDone = false;
function geoFixtures() {
  if (geoFixturesDone) return;
  geoFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'geosrc'), { recursive: true });
    fs.mkdirSync(path.join(dd, 'photo-tiles', 'esri', '1', '0'), { recursive: true });
    fs.writeFileSync(path.join(dd, 'photo-tiles', 'esri', '1', '0', '0.png'), 'PNGDATA');
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    ).run('plib_geo', 'GPS库', 'geosrc', 1700000080, null, 3, 'u1');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,latitude,longitude,geohash,geohash2,geohash3,geohash4,geohash5,geohash6,geohash7)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, rel, taken, lat, lng, gh) =>
      ins.run(
        id, 'plib_geo', rel, taken, 10, taken * 1000, 100, 100, 'image/jpeg', now - 3,
        null, 0, 'image', 3, 0, 0, lat, lng, gh,
        gh ? gh.slice(0, 2) : null,
        gh ? gh.slice(0, 3) : null,
        gh ? gh.slice(0, 4) : null,
        gh ? gh.slice(0, 5) : null,
        gh ? gh.slice(0, 6) : null,
        gh ? gh.slice(0, 7) : null,
      );
    mk('geo1', 'geosrc/g1.jpg', 1700001000, null, null, null);
    mk('geo2', 'geosrc/g2.jpg', 1700000900, 39.9042, 116.4074, 'wx4g0b7x');
    mk('geo3', 'geosrc/g3.jpg', 1700000990, null, null, null);
    const insC = db.prepare(
      `insert or replace into photo_gps_candidates (id,owner_id,photo_id,anchor_id,latitude,longitude,similarity,status,created_at) values (?,?,?,?,?,?,?,?,?)`,
    );
    insC.run('gc1', 'u1', 'geo1', 'geo2', 39.9042, 116.4074, 0.95, 'pending', now - 1);
    insC.run('gc2', 'u1', 'geo3', 'geo2', 39.9042, 116.4074, 0.88, 'pending', now - 1);
    db.close();
  }
}

let retrievalFixturesDone = false;
function retrievalFixtures() {
  if (retrievalFixturesDone) return;
  retrievalFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'retsrc'), { recursive: true });
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`,
    ).run('plib_ret', '检索库', 'retsrc', 1700000085, null, 2, 'u1');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,camera)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    ins.run('ret1', 'plib_ret', 'retsrc/a.jpg', 1700002000, 100, 1700002000000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 0, 'Canon R5');
    ins.run('ret2', 'plib_ret', 'retsrc/b.jpg', 1700001900, 100, 1700001900000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 1, 'Sony A7');
    ins.run('ret3', 'plib_ret', 'retsrc/c.jpg', 1668482400, 100, 1668482400000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 0, 'Canon R5');
    db.prepare(
      `insert or replace into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`,
    ).run('ra', '人物甲', 2, 'ret1', Buffer.alloc(4), 1700000100, 1700000100, 'fa', 0);
    db.prepare(
      `insert or replace into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`,
    ).run('rb', '人物乙', 1, 'ret1', Buffer.alloc(4), 1700000100, 1700000100, 'fb', 0);
    const insFace = db.prepare(
      `insert or replace into photo_faces (id,photo_id,emb,cluster_id,score,created_at,box_left,box_top,box_width,box_height,img_width,img_height) values (?,?,?,?,?,?,?,?,?,?,?,?)`,
    );
    insFace.run('fa', 'ret1', Buffer.from([0, 0, 0, 0]), 'ra', 0.9, 1700000100, 0, 0, 10, 10, 100, 100);
    insFace.run('fb', 'ret1', Buffer.from([0, 0, 0, 0]), 'rb', 0.8, 1700000101, 0, 0, 20, 20, 100, 100);
    insFace.run('fc', 'ret2', Buffer.from([0, 0, 0, 0]), 'ra', 0.7, 1700000102, 0, 0, 15, 15, 100, 100);
    insFace.run('fd', 'ret3', Buffer.from([0, 0, 0, 0]), 'ra', 0.85, 1700000103, 0, 0, 12, 12, 100, 100);
    db.prepare(
      `insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('ret1', '海滩', 0.9, 1700000100);
    db.prepare(
      `insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('ret2', '宠物', 0.8, 1700000100);
    db.prepare(
      `insert or replace into photo_activities (photo_id,label,score,updated_at) values (?,?,?,?)`,
    ).run('ret1', '游泳', 0.9, 1700000100);
    db.prepare(
      `insert or replace into photo_ocr (photo_id,text,updated_at) values (?,?,?)`,
    ).run('ret1', 'ZZZ_OCR_UNIQUE', 1700000100);
    db.close();
  }
}

let growthFixturesDone = false;
function growthFixtures() {
  if (growthFixturesDone) return;
  growthFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [[tsDataDir, tsFilesDir], [rsDataDir, rsFilesDir]]) {
    fs.mkdirSync(path.join(files, 'growsrc'), { recursive: true });
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`).run('plib_grow', '成长库', 'growsrc', now - 10, null, 3, 'ug');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,camera,latitude,longitude,geohash4,geohash5)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    ins.run('gr1', 'plib_grow', 'growsrc/a.jpg', 1700002000, 100, 1700002000000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 0, 'Canon', 39.9, 116.4, 'wx4g', 'wx4g0');
    ins.run('gr2', 'plib_grow', 'growsrc/b.jpg', 1700600000, 100, 1700600000000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 0, 'Canon', 39.9, 116.4, 'wx4g', 'wx4g0');
    ins.run('gr3', 'plib_grow', 'growsrc/c.jpg', 1701200000, 100, 1701200000000, 100, 100, 'image/jpeg', now - 2, null, 0, 'image', 3, 0, 0, 'Canon', 39.9, 116.4, 'wx4g', 'wx4g0');
    db.prepare(`insert or replace into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`).run('pg', '宝宝', 3, 'gr1', Buffer.alloc(4), now - 5, now - 5, 'fg1', 0);
    const insFace = db.prepare(`insert or replace into photo_faces (id,photo_id,emb,cluster_id,score,created_at,box_left,box_top,box_width,box_height,img_width,img_height,quality) values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    insFace.run('fg1', 'gr1', Buffer.from([0, 0, 0, 0]), 'pg', 0.9, now - 5, 10, 10, 10, 10, 100, 100, 80);
    insFace.run('fg2', 'gr2', Buffer.from([0, 0, 0, 0]), 'pg', 0.9, now - 5, 10, 10, 10, 10, 100, 100, 90);
    insFace.run('fg3', 'gr3', Buffer.from([0, 0, 0, 0]), 'pg', 0.9, now - 5, 10, 10, 10, 10, 100, 100, 85);
    db.prepare(`insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`).run('gr1', '公园', 0.9, now - 5);
    db.prepare(`insert or replace into photo_growth_stages
      (id,owner_id,person_id,granularity,seq,start_at,end_at,place_key,place_name,span_kind,title,subtitle,cover_asset_id,cover_path,secondary_path,cover_score,reason_json,photo_count,milestone,hint,locked,hidden,version,created_at,updated_at)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`).run('gs1', 'ug', 'pg', 'auto', 1, 1700002000, 1701200000, '北京市 北京市', '北京市', 'auto', '北京市', '', 'gr1', 'growsrc/a.jpg', 'growsrc/b.jpg', 0.8, '{"grade":"scenePortrait"}', 3, 'firstPlace', '', 0, 0, 2, now - 5, now - 5);
    const insAsset = db.prepare(`insert or replace into photo_growth_stage_assets (stage_id,asset_id,rank,score,reason_json) values (?,?,?,?,?)`);
    insAsset.run('gs1', 'gr1', 1, 0.9, '{"grade":"scenePortrait"}');
    insAsset.run('gs1', 'gr2', 2, 0.8, '{"grade":"portrait"}');
    insAsset.run('gs1', 'gr3', 3, 0.7, '{"grade":"portrait"}');
    db.prepare(`insert or replace into photo_growth_track_state (owner_id,person_id,granularity,asset_count,last_asset_at,version,built_at) values (?,?,?,?,?,?,?)`).run('ug', 'pg', 'auto', 3, 1701200000, 2, now - 5);
    db.close();
  }
}

let faceMergeFixturesDone = false;
function faceMergeFixtures() {
  if (faceMergeFixturesDone) return;
  faceMergeFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const arr = new Array(512).fill(0);
  arr[1] = 1;
  const centroid = Buffer.from(new Float32Array(arr).buffer);
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    const ins = db.prepare(
      `insert or replace into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`,
    );
    ins.run('m1', null, 1, null, centroid, now, now, null, 0);
    ins.run('m2', null, 1, null, centroid, now, now, null, 0);
    db.close();
  }
}

let faceLowScoreDone = false;
function faceLowScoreFixture() {
  if (faceLowScoreDone) return;
  faceLowScoreDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const dd of [tsDataDir, rsDataDir]) {
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(
      `insert or replace into photo_faces (id,photo_id,emb,cluster_id,score,created_at,box_left,box_top,box_width,box_height,img_width,img_height) values (?,?,?,?,?,?,?,?,?,?,?,?)`,
    ).run('flowscore', 'p1', Buffer.from([0, 0, 0, 0]), null, 0.1, now, 0, 0, 10, 10, 100, 100);
    db.close();
  }
}

// ---- P4-T4：记忆 / 旅程 / 人脸管理 夹具与工具 ----
function kdLocalSec(daysAgo, h, m) {
  const d = new Date();
  d.setHours(h, m, 0, 0);
  d.setDate(d.getDate() - daysAgo);
  return Math.floor(d.getTime() / 1000);
}
function kdYmdLocal(sec) {
  const d = new Date(sec * 1000);
  const p = (n) => String(n).padStart(2, '0');
  return `${d.getFullYear()}-${p(d.getMonth() + 1)}-${p(d.getDate())}`;
}
function kdLocalMonth(y, m, d, h) {
  return Math.floor(new Date(y, m - 1, d, h ?? 12, 0, 0).getTime() / 1000);
}
function kdEmb512(sig) {
  const a = new Array(512).fill(0);
  a[500] = 1;
  for (let i = 0; i < sig.length; i += 1) a[i] = sig[i];
  return Buffer.from(new Float32Array(a).buffer);
}

let memFixturesDone = false;
function memFixtures() {
  if (memFixturesDone) return;
  memFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  const fixed = now - 100;
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'memsrc'), { recursive: true });
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    db.prepare(`insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`)
      .run('plib_mem', '记忆库', 'memsrc', now - 500, null, 0, 'um');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,latitude,longitude,geohash5,camera)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, taken, w, h, extra = {}) =>
      ins.run(id, 'plib_mem', `memsrc/${id}.jpg`, taken, 100, taken * 1000, w, h, 'image/jpeg', fixed, null, 0, 'image', 3, 0, 0, extra.lat ?? null, extra.lng ?? null, extra.gh ?? null, extra.camera ?? null);
    for (let i = 0; i < 13; i += 1) {
      mk(`mA${i + 1}`, MEM_T_A + i * 1500, i % 2 === 0 ? 1600 : 900, i % 2 === 0 ? 900 : 1600, { lat: 39.9042, lng: 116.4074, gh: 'wx4g0', camera: 'Canon R5' });
    }
    const insScene = db.prepare(`insert or replace into photo_scenes (photo_id,label,score,updated_at) values (?,?,?,?)`);
    insScene.run('mA1', '海滩', 0.9, fixed);
    insScene.run('mA2', '山', 0.8, fixed);
    insScene.run('mA4', '海滩', 0.6, fixed);
    const insAct = db.prepare(`insert or replace into photo_activities (photo_id,label,score,updated_at) values (?,?,?,?)`);
    insAct.run('mA1', '游泳', 0.9, fixed);
    insAct.run('mA2', '徒步', 0.7, fixed);
    for (let i = 0; i < 4; i += 1) mk(`mB${i + 1}`, MEM_T_B + i * 1200, 1600, 900, { lat: 31.2304, lng: 121.4737, gh: 'wtw3s' });
    mk('mC1', MEM_T_C, 1200, 800, { lat: 23.1291, lng: 113.2644, gh: 'ws0e9' });
    mk('mC2', MEM_T_C + 600, 800, 1200, { lat: 23.1291, lng: 113.2644, gh: 'ws0e9' });
    mk('mD1', MEM_T_D, 1000, 1000, { lat: 30.5728, lng: 104.0668, gh: 'wm6n2' });
    const places = [
      [39.9042, 116.4074, 'wx4g0'], [39.9042, 116.4074, 'wx4g0'],
      [31.2304, 121.4737, 'wtw3s'], [31.2304, 121.4737, 'wtw3s'],
      [23.1291, 113.2644, 'ws0e9'], [23.1291, 113.2644, 'ws0e9'],
      [30.5728, 104.0668, 'wm6n2'], [30.5728, 104.0668, 'wm6n2'],
      [30.2741, 120.1551, 'wtmkn'], [30.2741, 120.1551, 'wtmkn'],
      [39.9042, 116.4074, 'wx4g0'], [39.9042, 116.4074, 'wx4g0'],
    ];
    const sceneLabels = ['海滩', '山', '夜景', '城市', '美食', '宠物'];
    const actLabels = ['徒步', '游泳', '跑步', '骑行'];
    const cams = ['Canon R5', 'Canon R5', 'Sony A7M4', 'Sony A7M4', 'iPhone 15 Pro', 'iPhone 15 Pro'];
    for (let m = 1; m <= 12; m += 1) {
      const id = `yr${m}`;
      const p = places[m - 1];
      mk(id, kdLocalMonth(2023, m, 15, 12), m % 2 === 0 ? 1600 : 900, m % 2 === 0 ? 900 : 1600, { lat: p[0], lng: p[1], gh: p[2], camera: cams[(m - 1) % 6] });
      insScene.run(id, sceneLabels[(m - 1) % 6], 0.5 + (m % 5) * 0.05, fixed);
      insAct.run(id, actLabels[(m - 1) % 4], 0.6, fixed);
      insAct.run(id, actLabels[m % 4], 0.4, fixed);
    }
    const insOcr = db.prepare(`insert or replace into photo_ocr (photo_id,text,updated_at) values (?,?,?)`);
    mk('tk1', kdLocalMonth(2023, 5, 1, 8), 1600, 900);
    mk('tk2', kdLocalMonth(2023, 5, 3, 14), 1600, 900);
    mk('tk3', kdLocalMonth(2023, 10, 2, 9), 1600, 900);
    mk('tk4', kdLocalMonth(2023, 6, 1, 10), 1600, 900);
    mk('tk5', kdLocalMonth(2023, 6, 2, 10), 1600, 900);
    mk('tk6', kdLocalMonth(2023, 8, 8, 10), 1600, 900);
    insOcr.run('tk1', '铁路电子客票 G102次 北京南站 上海虹桥站 2023-05-01 08:30 二等座 08车12F 票价:553.0元 检票口A12', fixed);
    insOcr.run('tk2', '车次 G105 上海虹桥站 北京南站 2023年5月3日 14:05 一等座 03车05A ￥933', fixed);
    insOcr.run('tk3', '登机牌 航班 CZ3101 广州白云机场 北京首都机场 2023-10-02 09:40 经济舱 座位 32A 票价 1200', fixed);
    insOcr.run('tk4', '故宫博物院 门票 入场券 取票码 8899 2023-06-01 09:00', fixed);
    insOcr.run('tk5', '超市小票 合计 23.50 元 谢谢惠顾 2023-06-02', fixed);
    insOcr.run('tk6', '登机口 32B 登机牌 CA1301 北京首都机场 广州白云机场 2023/08/08 10:20 公务舱 座位号 02A', fixed);
    const insMark = db.prepare(`insert or replace into photo_memory_marks (id,owner_id,day,status,note,created_at,updated_at) values (?,?,?,?,?,?,?)`);
    insMark.run('mk_c', 'um', MEM_D_C, 'saved', '宝宝第一次走路', fixed, fixed);
    insMark.run('mk_d', 'um', MEM_D_D, 'ignored', '', fixed, fixed);
    insMark.run('mk_e', 'um', MEM_D_E, 'saved', '', fixed, fixed);
    db.prepare(`insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`)
      .run('plib_memdeg', '无OCR库', 'memsrc', now - 500, null, 0, 'un');
    db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`)
      .run('mdeg1', 'plib_memdeg', 'memsrc/mdeg1.jpg', MEM_T_A, 100, MEM_T_A * 1000, 1600, 900, 'image/jpeg', fixed, null, 0, 'image', 3, 0, 0);
    db.close();
  }
}

let jrnFixturesDone = false;
function jrnFixtures() {
  if (jrnFixturesDone) return;
  jrnFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'jrsrc'), { recursive: true });
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    for (const t of ['photo_journey_trips', 'photo_journey_stops', 'photo_journey_frames', 'photo_journey_trip_ops', 'photo_journey_trip_alias', 'photo_journey_state', 'photo_journey_home', 'photo_journey_place_names']) {
      try { db.prepare(`delete from ${t}`).run(); } catch { /* ignore */ }
    }
    db.prepare(`insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`)
      .run('plib_jr', '旅程库', 'jrsrc', now - 400, null, 0, 'uj');
    const ins = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked,latitude,longitude,geohash5,favorite)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mk = (id, rel, taken, lat, lng, gh, w, h, fav = 0) =>
      ins.run(id, 'plib_jr', rel, taken, 100, taken * 1000, w, h, 'image/jpeg', now - 50, null, 0, 'image', 3, 0, 0, lat, lng, gh, fav);
    const bj = [39.9042, 116.4074, 'wx4g0'];
    const sh = [31.2304, 121.4737, 'wtw3s'];
    const gz = [23.1291, 113.2644, 'ws0e9'];
    mk('jrA1', 'jrsrc/a1.jpg', JRN_T0, ...bj, 1600, 900, 1);
    mk('jrA2', 'jrsrc/a2.jpg', JRN_T0 + 1800, ...bj, 1600, 900);
    mk('jrA3', 'jrsrc/a3.jpg', JRN_T0 + 7200, ...bj, 900, 1600);
    mk('jrA4', 'jrsrc/a4.jpg', JRN_T0 + 10800, ...bj, 1600, 900);
    mk('jrA5', 'jrsrc/a5.jpg', JRN_T0 + 5 * 3600, ...sh, 1600, 900);
    mk('jrA6', 'jrsrc/a6.jpg', JRN_T0 + 5 * 3600 + 1800, ...sh, 1600, 900);
    mk('jrA7', 'jrsrc/a7.jpg', JRN_T0 + 7 * 3600, ...sh, 1600, 900);
    mk('jrN1', 'jrsrc/nogps.jpg', JRN_T0 + 2400, null, null, null, 1600, 900);
    mk('jrS1', 'jrsrc/Screenshot_1.jpg', JRN_T0 + 2700, ...bj, 1600, 900);
    mk('jrB1', 'jrsrc/b1.jpg', JRN_T2, ...gz, 1600, 900);
    mk('jrB2', 'jrsrc/b2.jpg', JRN_T2 + 1800, ...gz, 1600, 900);
    mk('jrB3', 'jrsrc/b3.jpg', JRN_T2 + 5400, ...gz, 1600, 900);
    mk('jrB4', 'jrsrc/b4.jpg', JRN_T2 + 7200, ...gz, 1600, 900);
    db.close();
  }
}

let faceMgmtFixturesDone = false;
function faceMgmtFixtures() {
  if (faceMgmtFixturesDone) return;
  faceMgmtFixturesDone = true;
  const Database = require(path.join(root, 'node_modules', 'better-sqlite3'));
  const now = Math.floor(Date.now() / 1000);
  for (const [dd, files] of [
    [tsDataDir, tsFilesDir],
    [rsDataDir, rsFilesDir],
  ]) {
    fs.mkdirSync(path.join(files, 'fmsrc'), { recursive: true });
    const db = new Database(path.join(dd, 'colanas.sqlite'));
    db.pragma('busy_timeout = 5000');
    for (const t of ['photo_faces', 'photo_face_clusters', 'photo_face_merge_log']) {
      try { db.prepare(`delete from ${t}`).run(); } catch { /* ignore */ }
    }
    db.prepare(`insert or replace into photo_libraries (id,name,root_path,created_at,last_scan_at,items,owner_id) values (?,?,?,?,?,?,?)`)
      .run('plib_fm', '人脸库', 'fmsrc', now - 300, null, 0, 'uf');
    const insItem = db.prepare(`insert or replace into photo_items
      (id,library_id,rel_path,taken_at,size,mtime,width,height,mime,created_at,content_md5,orig_size,media_kind,media_ver,ai_done_mask,labels_locked)
      values (?,?,?,?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const photos = ['fpA1', 'fpA2', 'fpA3', 'fpA4', 'fpA5', 'fpB1', 'fpB2', 'fpB3', 'fpB4', 'fpC1', 'fpC2', 'fpD1', 'fpD2', 'fpE1', 'fpE2', 'fpF1', 'fpU1', 'fpU2', 'fpU3', 'fpG1'];
    photos.forEach((id, i) => insItem.run(id, 'plib_fm', `fmsrc/${id}.jpg`, now - 20000 + i * 100, 100, (now - 20000) * 1000 + i * 100000, 200, 200, 'image/jpeg', now - 50, null, 0, 'image', 3, 0, 0));
    const insC = db.prepare(`insert or replace into photo_face_clusters (id,name,size,cover_photo_id,centroid,created_at,updated_at,cover_face_id,hidden) values (?,?,?,?,?,?,?,?,?)`);
    insC.run('fcA', '阿明', 4, 'fpA1', kdEmb512([1, 0, 0]), now - 100, now - 100, 'fa1', 0);
    insC.run('fcB', '阿蓝', 4, 'fpB1', kdEmb512([0.1, 0.99, 0]), now - 100, now - 100, 'fb1', 0);
    insC.run('fcC', null, 2, 'fpC1', kdEmb512([0, 0, 1]), now - 100, now - 100, 'fc1', 0);
    insC.run('fcD', '隐藏人', 2, 'fpD1', kdEmb512([0, 0, -1]), now - 100, now - 100, 'fd1', 1);
    insC.run('fcE', '小美', 2, 'fpE1', kdEmb512([0.95, 0.3, 0]), now - 100, now - 100, 'fe1', 0);
    insC.run('fcF', '撞脸', 1, 'fpF1', kdEmb512([0.9, 0.42, 0]), now - 100, now - 100, 'ff1', 0);
    insC.run('fcG', '小刚', 1, 'fpG1', kdEmb512([0.2, 0.3, 0.9]), now - 100, now - 100, 'fg1', 0);
    const insF = db.prepare(`insert or replace into photo_faces (id,photo_id,emb,cluster_id,score,created_at,box_left,box_top,box_width,box_height,img_width,img_height,quality) values (?,?,?,?,?,?,?,?,?,?,?,?,?)`);
    const mkF = (id, photo, sig, cid, score, off, box, quality = 80) => {
      if (box === null) insF.run(id, photo, kdEmb512(sig), cid, score, now - 100 + off, null, null, null, null, null, null, quality);
      else insF.run(id, photo, kdEmb512(sig), cid, score, now - 100 + off, box[0], box[1], box[2], box[3], 200, 200, quality);
    };
    mkF('fa1', 'fpA1', [1, 0, 0], 'fcA', 0.95, 1, [10, 10, 40, 40]);
    mkF('fa2', 'fpA2', [0.99, 0.05, 0], 'fcA', 0.9, 2, [30, 20, 30, 30]);
    mkF('fa3', 'fpA3', [0.98, 0.1, 0], 'fcA', 0.85, 3, [20, 30, 50, 50]);
    mkF('fa4', 'fpA4', [0.97, 0.12, 0], 'fcA', 0.8, 4, [5, 5, 20, 20]);
    mkF('fb1', 'fpB1', [0.1, 0.99, 0], 'fcB', 0.9, 5, [10, 10, 40, 40]);
    mkF('fb2', 'fpB2', [0.12, 0.98, 0], 'fcB', 0.88, 6, [10, 10, 45, 45]);
    mkF('fb3', 'fpB3', [0.15, 0.97, 0], 'fcB', 0.86, 7, [10, 10, 35, 35]);
    mkF('fb4', 'fpB4', [0.2, 0.96, 0], 'fcB', 0.84, 8, [10, 10, 30, 30]);
    mkF('fc1', 'fpC1', [0, 0, 1], 'fcC', 0.7, 9, [12, 12, 20, 20]);
    mkF('fc1b', 'fpA2', [0, 0, -1], 'fcC', 0.6, 10, [12, 12, 22, 22]);
    mkF('fd1', 'fpD1', [0, 0, -1], 'fcD', 0.9, 11, [14, 14, 20, 20]);
    mkF('fd2', 'fpD2', [0, 0.1, -0.9], 'fcD', 0.8, 12, [14, 14, 20, 20]);
    mkF('fe1', 'fpE1', [0.95, 0.3, 0], 'fcE', 0.92, 13, [16, 16, 30, 30]);
    mkF('fe2', 'fpE2', [0.93, 0.35, 0], 'fcE', 0.9, 14, [16, 16, 30, 30]);
    mkF('ff1', 'fpA1', [0.9, 0.42, 0], 'fcF', 0.75, 15, [60, 60, 20, 20]);
    mkF('fu1', 'fpU1', [0.99, 0.06, 0], null, 0.9, 16, [18, 18, 25, 25]);
    mkF('fu2', 'fpU2', [0.62, 0.58, 0], null, 0.8, 17, [18, 18, 25, 25]);
    mkF('fu3', 'fpU3', [0, 0, 0.5], null, 0.5, 18, null);
    mkF('fg1', 'fpG1', [0.2, 0.3, 0.9], 'fcG', 0.7, 19, [18, 18, 25, 25]);
    db.close();
  }
}

/** 等到下一个整秒刚过 25ms 再继续：让同一秒内连续创建的记录获得确定的同秒时间戳。 */
async function waitFreshSecond() {
  const wait = (1000 - (Date.now() % 1000)) + 25;
  await new Promise((r) => setTimeout(r, wait));
}

(async () => {
  const tsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-diff-ts-'));
  const rsDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-diff-rs-'));
  tsDataDir = tsDir;
  rsDataDir = rsDir;
  tsFilesDir = path.join(tsDir, 'files');
  rsFilesDir = path.join(rsDir, 'files');
  setupFiles(tsFilesDir);
  setupFiles(rsFilesDir);
  // photo AI sidecar mock（P4-T2）：临时模型目录 + 仓库内 mock script，双端共享同一套环境变量
  const mockModelDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-photo-ai-mock-'));
  for (const d of ['faces/edgeface', 'places365', 'clip']) {
    fs.mkdirSync(path.join(mockModelDir, d), { recursive: true });
  }
  fs.writeFileSync(path.join(mockModelDir, 'faces', 'edgeface', 'model.onnx'), 'mock');
  fs.writeFileSync(path.join(mockModelDir, 'places365', 'resnet50_places365.onnx'), 'mock');
  fs.writeFileSync(
    path.join(mockModelDir, 'clip', 'query_lexicon.json'),
    JSON.stringify({
      dim: 2,
      entries: [
        { key: '测试', prompt: '测试', binding: '海滩' },
        { key: '猫', prompt: '猫', binding: '宠物特写' },
      ],
    }),
  );
  fs.writeFileSync(
    path.join(mockModelDir, 'clip', 'query_embeds.bin'),
    Buffer.from(new Float32Array([1, 0, 0, 1]).buffer),
  );
  fs.writeFileSync(
    path.join(mockModelDir, 'clip', 'text_embeds.json'),
    JSON.stringify({ dim: 2, labels: ['海滩', '宠物特写'] }),
  );
  fs.writeFileSync(
    path.join(mockModelDir, 'clip', 'text_embeds.bin'),
    Buffer.from(new Float32Array([1, 0, 0, 1]).buffer),
  );
  process.env.COLANAS_MODEL_DIR = mockModelDir;
  process.env.COLANAS_PHOTO_AI_SIDECAR = path.join(root, 'tool', 'parity', 'mock-photo-ai.js');
  process.env.COLANAS_PHOTO_AI_MOCK = '1';
  delete process.env.COLANAS_PHOTO_AI_DISABLED;
  // 门禁稳定性：关闭文件监控/轮询与 8s 演员头像启动任务链，避免定时后台任务
  // 在对照中途改变库 items / 任务列表，造成同一提交时过时不过的竞态误报。
  process.env.COLANAS_WATCH = '0';
  process.env.COLANAS_POLL_INTERVAL_MS = '0';
  process.env.COLANAS_DISABLE_STARTUP_TASK_CHAIN = '1';
  // TS 侧默认任务并发只有 1（systemSettings 缺省），长任务会堵住 photo.ai.scan；
  // 与 Rust 侧启动 env 对齐为 8，避免双端队列进度不一致造成任务类用例竞态。
  process.env.COLANAS_TASK_CONCURRENCY = '8';
  const mockFfmpeg = path.join(root, 'vendor', 'ffmpeg', process.platform === 'win32' ? 'ffmpeg.exe' : 'ffmpeg');
  if (fs.existsSync(mockFfmpeg)) process.env.COLANAS_FFMPEG = mockFfmpeg;
  const sides = {
    ts: { repl: [tsFilesDir, tsFilesDir.replace(/\\/g, '/'), tsDir, tsDir.replace(/\\/g, '/')] },
    rs: { repl: [rsFilesDir, rsFilesDir.replace(/\\/g, '/'), rsDir, rsDir.replace(/\\/g, '/')] },
  };
  const ts = await startTs(tsDir, tsFilesDir);
  let rs;
  try {
    rs = await startRust(rsDir, rsFilesDir);
  } catch (e) {
    console.error('[FATAL]', e.message);
    await ts.close();
    process.exit(1);
  }
  let failed = 0;
  const verbose = process.argv.includes('--verbose');
  await ensureMockServer();
  for (const spec of requests) {
    if (spec.before) await spec.before();
    let a, b;
    try {
      const caps = globalThis.__caps || (globalThis.__caps = { ts: {}, rs: {} });
      a = await ts.request(substSpec(spec, caps.ts));
      if (spec.waitJob) a = await waitJobTerminal(ts, spec);
      else if (spec.waitIndex) a = await waitIndexTerminal(ts, spec);
      else if (spec.waitTask) {
        await waitTaskTerminal(ts, spec, a);
        grabCaptures(spec, a, caps.ts);
      } else grabCaptures(spec, a, caps.ts);
      b = await rs.request(substSpec(spec, caps.rs));
      if (spec.waitJob) b = await waitJobTerminal(rs, spec);
      else if (spec.waitIndex) b = await waitIndexTerminal(rs, spec);
      else if (spec.waitTask) {
        await waitTaskTerminal(rs, spec, b);
        grabCaptures(spec, b, caps.rs);
      } else grabCaptures(spec, b, caps.rs);
    } catch (e) {
      failed++;
      console.log(`[ERR ] ${spec.name}: ${e.message}`);
      continue;
    }
    sides.ts.normKeys = spec.normKeys || [];
    sides.rs.normKeys = spec.normKeys || [];
    sides.ts.ignoreJsonPaths = spec.ignoreJsonPaths || [];
    sides.rs.ignoreJsonPaths = spec.ignoreJsonPaths || [];
    const diffs = compareOne(spec, a, b, sides);
    if (diffs.length === 0) {
      console.log(`[OK  ] ${spec.name}`);
    } else {
      failed++;
      console.log(`[DIFF] ${spec.name}`);
      for (const d of diffs.slice(0, 4)) console.log('       ' + d);
      if (verbose) {
        console.log('       ts  :', a.status, JSON.stringify(a.body).slice(0, 400));
        console.log('       rust:', b.status, JSON.stringify(b.body).slice(0, 400));
      }
    }
  }
  await ts.close();
  await rs.close();
  for (const d of [tsDir, rsDir, mockModelDir]) {
    try {
      fs.rmSync(d, { recursive: true, force: true, maxRetries: 5, retryDelay: 100 });
    } catch { /* ignore */ }
  }
  console.log(`[summary] ${requests.length - failed}/${requests.length} matched`);
  process.exit(failed ? 1 : 0);
})().catch((e) => {
  console.error('[FATAL]', e);
  process.exit(1);
});
