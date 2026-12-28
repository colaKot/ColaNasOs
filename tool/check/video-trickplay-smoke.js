#!/usr/bin/env node
/**
 * 进度条缩略图预览（Trickplay）验收：
 *   默认关闭 → 扫描/开启开关 → 后台任务生成 sprite 图集 → 索引与雪碧图可取
 *   → 越界 404 → 关闭开关即不再下发 → 重新开启命中缓存 → 删库清缓存
 *
 * 需要 ffmpeg 生成测试片；没有 ffmpeg 时只验证「默认关闭 + ready=false」降级链路。
 * 需 Electron 运行时（better-sqlite3 为 Electron ABI），脚本自动自举。
 * 用法：node tool/check/video-trickplay-smoke.js
 */
'use strict';

const path = require('node:path');
const fs = require('node:fs');
const os = require('node:os');
const { spawnSync } = require('node:child_process');

if (!process.versions.electron) {
  const exe = path.join(
    process.cwd(),
    'node_modules',
    'electron',
    'dist',
    process.platform === 'win32' ? 'electron.exe' : 'electron',
  );
  if (!fs.existsSync(exe)) {
    console.error('[FATAL] 找不到 electron，请先 npm install');
    process.exit(2);
  }
  const r = spawnSync(exe, [__filename], {
    stdio: 'inherit',
    env: Object.assign({}, process.env, { ELECTRON_RUN_AS_NODE: '1' }),
  });
  process.exit(typeof r.status === 'number' ? r.status : 1);
}

const root = path.join(__dirname, '..', '..');
const { startKernel } = require(path.join(root, 'tool', 'check', '_backend.js'));

process.env.COLANAS_LOG_FILE = '0';
process.chdir(root);

/** 与 src/modules/video/ffmpeg.ts 一致：环境变量 → vendor（jellyfin-ffmpeg）→ PATH */
function findFfmpeg() {
  const env = process.env.COLANAS_FFMPEG;
  if (env && env.trim()) return env.trim();
  const exe = process.platform === 'win32' ? 'ffmpeg.exe' : 'ffmpeg';
  const vendor = path.join(root, 'vendor', 'ffmpeg');
  for (const p of [path.join(vendor, exe), path.join(vendor, 'bin', exe)]) {
    if (fs.existsSync(p)) return p;
  }
  return exe;
}

const FFMPEG = findFfmpeg();
if (FFMPEG !== 'ffmpeg' && FFMPEG !== 'ffmpeg.exe') process.env.COLANAS_FFMPEG = FFMPEG;

function hasFfmpeg() {
  const r = spawnSync(FFMPEG, ['-version'], { encoding: 'utf-8' });
  return r.status === 0;
}

function makeVideo(out, seconds) {
  const r = spawnSync(
    FFMPEG,
    [
      '-hide_banner',
      '-loglevel',
      'error',
      '-y',
      '-f',
      'lavfi',
      '-i',
      `testsrc=size=320x240:rate=25:duration=${seconds}`,
      '-c:v',
      'libx264',
      '-pix_fmt',
      'yuv420p',
      out,
    ],
    { encoding: 'utf-8' },
  );
  return r.status === 0 && fs.existsSync(out) && fs.statSync(out).size > 1000;
}

const sleep = (ms) => new Promise((r) => setTimeout(r, ms));

(async () => {
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-trick-'));
  const filesRoot = path.join(dataDir, 'files');
  const movies = path.join(filesRoot, 'movies');
  fs.mkdirSync(movies, { recursive: true });

  const ffmpeg = hasFfmpeg();
  // 65s：跨过「时长 >= 60s」的门槛，且够 7 帧（10 秒间隔）
  const made = ffmpeg && makeVideo(path.join(movies, 'Trick.mp4'), 65);
  if (!made) fs.writeFileSync(path.join(movies, 'Trick.mp4'), Buffer.alloc(4096, 3));

  process.env.COLANAS_DEV_TOKEN = '1';
  process.env.COLANAS_FILES_ROOT = filesRoot;
  process.env.COLANAS_JWT_SECRET = 'test-secret-0123456789abcdef';

  const k = await startKernel({ dataDir, port: 0, listen: false });
  const app = k.app;

  const results = [];
  const check = (name, ok, detail) => results.push({ name, ok, detail: detail || '' });

  const tokenRes = await app.inject({
    method: 'POST',
    url: '/api/v1/auth/dev-token',
    // tasks:read 用于轮询迁移任务进度
    payload: {
      sub: 'u1',
      scopes: ['video:read', 'video:write', 'files:read', 'tasks:read'],
    },
  });
  const bearer = { authorization: 'Bearer ' + tokenRes.json().token };

  const indexOf = async (id) =>
    (
      await app.inject({
        method: 'GET',
        url: '/api/v1/video/trickplay/index?id=' + encodeURIComponent(id),
        headers: bearer,
      })
    ).json();
  const spriteOf = async (id, n) =>
    app.inject({
      method: 'GET',
      url:
        '/api/v1/video/trickplay/sprite?id=' +
        encodeURIComponent(id) +
        '&n=' +
        encodeURIComponent(String(n)),
      headers: bearer,
    });
  const waitReady = async (id, ms) => {
    const deadline = Date.now() + ms;
    let last = null;
    while (Date.now() < deadline) {
      last = await indexOf(id);
      if (last && last.ready === true) return last;
      await sleep(500);
    }
    return last;
  };

  // 1. 建库 + 扫描
  let r = await app.inject({
    method: 'POST',
    url: '/api/v1/video/libraries',
    headers: bearer,
    payload: { name: 'Movies', path: '/movies' },
  });
  const lib = r.json();
  check('library_create', r.statusCode === 200 && !!lib.id, JSON.stringify(lib).slice(0, 80));

  r = await app.inject({ method: 'POST', url: '/api/v1/video/scan', headers: bearer, payload: {} });
  check('scan_ok', r.statusCode === 200 && r.json().videos === 1, JSON.stringify(r.json()));

  const list = (
    await app.inject({ method: 'GET', url: '/api/v1/video/list?limit=5', headers: bearer })
  ).json();
  const item = (list.items || [])[0];
  check('item_present', !!item && item.title === 'Trick', (list.items || []).length + ' items');

  // 2. 默认关闭：索引 ready=false
  const st = (
    await app.inject({ method: 'GET', url: '/api/v1/video/settings', headers: bearer })
  ).json();
  check('default_off', st && st.trickplay && st.trickplay.enabled === false, JSON.stringify(st && st.trickplay));
  if (item) {
    const off = await indexOf(item.id);
    check('index_off_ready_false', off && off.ready === false, JSON.stringify(off));
  }

  // 缓存根（默认 dataDir/trickplay；迁移成功后换成新目录，供最后删库检查用）
  let cacheRoot = path.join(dataDir, 'trickplay');

  // 3. 打开开关（入队「全部库」），等待后台任务生成
  r = await app.inject({
    method: 'PUT',
    url: '/api/v1/video/settings',
    headers: bearer,
    payload: { trickplay: { enabled: true } },
  });
  check('settings_put_ok', r.statusCode === 200 && r.json().ok === true, 'status=' + r.statusCode);

  if (item && made) {
    const idx = await waitReady(item.id, 120_000);
    check(
      'index_ready',
      !!idx && idx.ready === true,
      JSON.stringify(idx).slice(0, 200),
    );
    if (idx && idx.ready === true) {
      check(
        'index_spec',
        idx.intervalMs === 10000 &&
          idx.cols === 10 &&
          idx.rows === 10 &&
          idx.cellW === 320 &&
          idx.cellH > 0 &&
          idx.count >= 6 &&
          idx.sprites >= 1 &&
          (idx.ext === 'webp' || idx.ext === 'jpg'),
        JSON.stringify(idx),
      );

      const sp = await spriteOf(item.id, 0);
      const body = sp.rawPayload || Buffer.alloc(0);
      const isWebp = body.length > 12 && body.slice(0, 4).toString('ascii') === 'RIFF' && body.slice(8, 12).toString('ascii') === 'WEBP';
      const isJpg = body.length > 3 && body[0] === 0xff && body[1] === 0xd8;
      check(
        'sprite_bytes',
        sp.statusCode === 200 &&
          /image\/(webp|jpeg)/.test(String(sp.headers['content-type'] || '')) &&
          (isWebp || isJpg),
        `status=${sp.statusCode} type=${sp.headers['content-type']} len=${body.length}`,
      );

      const bad = await spriteOf(item.id, 999);
      check('sprite_out_of_range_404', bad.statusCode === 404, 'status=' + bad.statusCode);
    }

    // 4. 关闭开关：立刻 404 / ready=false（缓存仍在，不删盘）
    await app.inject({
      method: 'PUT',
      url: '/api/v1/video/settings',
      headers: bearer,
      payload: { trickplay: { enabled: false } },
    });
    const off = await indexOf(item.id);
    const offSprite = await spriteOf(item.id, 0);
    check(
      'disable_hides',
      off && off.ready === false && offSprite.statusCode === 404,
      `ready=${off && off.ready} sprite=${offSprite.statusCode}`,
    );

    // 5. 重新开启：命中已生成缓存，应很快 ready（不重新跑 ffmpeg）
    await app.inject({
      method: 'PUT',
      url: '/api/v1/video/settings',
      headers: bearer,
      payload: { trickplay: { enabled: true } },
    });
    const again = await waitReady(item.id, 10_000);
    check('reenable_cache_hit', !!again && again.ready === true, JSON.stringify(again).slice(0, 120));

    // 5.5 迁移缓存目录：入队任务 → 轮询到 done → 配置更新 + 新根有缓存 + 雪碧图仍可取
    const parent = path.join(dataDir, 'moved-cache');
    const rel = await app.inject({
      method: 'POST',
      url: '/api/v1/video/trickplay/relocate',
      headers: bearer,
      payload: { to: parent },
    });
    const relBody = rel.json();
    check(
      'relocate_enqueued',
      rel.statusCode === 200 && !!relBody.taskId && relBody.to === path.join(parent, 'trickplay'),
      JSON.stringify(relBody).slice(0, 160),
    );
    let taskState = '';
    let taskErr = '';
    const relDeadline = Date.now() + 60_000;
    while (Date.now() < relDeadline) {
      const t = (
        await app.inject({
          method: 'GET',
          url: '/api/v1/tasks/' + encodeURIComponent(relBody.taskId || ''),
          headers: bearer,
        })
      ).json();
      taskState = String(t.state || '');
      taskErr = String(t.error || '');
      if (taskState === 'done' || taskState === 'failed') break;
      await sleep(300);
    }
    check('relocate_task_done', taskState === 'done', `state=${taskState} ${taskErr}`.trim());

    const st2 = (
      await app.inject({ method: 'GET', url: '/api/v1/video/settings', headers: bearer })
    ).json();
    cacheRoot = path.join(parent, 'trickplay');
    check(
      'relocate_config',
      !!st2 &&
        !!st2.trickplay &&
        st2.trickplay.effectiveDir === cacheRoot &&
        fs.existsSync(path.join(cacheRoot, lib.id)),
      JSON.stringify(st2 && st2.trickplay),
    );
    const movedSprite = await spriteOf(item.id, 0);
    check('relocate_sprite_ok', movedSprite.statusCode === 200, 'status=' + movedSprite.statusCode);
  } else if (item) {
    check('index_ready', false, 'ffmpeg 不可用，跳过生成断言');
  }

  // 6. 删库清缓存目录
  if (lib && lib.id) {
    await app.inject({
      method: 'POST',
      url: '/api/v1/video/libraries/remove',
      headers: bearer,
      payload: { id: lib.id },
    });
    let gone = false;
    for (let i = 0; i < 40; i += 1) {
      if (!fs.existsSync(path.join(cacheRoot, lib.id))) {
        gone = true;
        break;
      }
      await sleep(250);
    }
    check('library_remove_purges', gone, path.join(cacheRoot, lib.id));
  }

  await k.app.close();
  fs.rmSync(dataDir, { recursive: true, force: true });

  let failed = 0;
  for (const t of results) {
    console.log(`${t.ok ? 'PASS' : 'FAIL'}  ${t.name}${t.detail ? '  ' + t.detail : ''}`);
    if (!t.ok) failed += 1;
  }
  console.log(`\n${results.length - failed}/${results.length} passed`);
  process.exit(failed === 0 ? 0 : 1);
})().catch((err) => {
  console.error('[FATAL]', err && err.stack ? err.stack : err);
  process.exit(1);
});
