#!/usr/bin/env node
/**
 * 旅程回放 P1 验收（Trip 落库 + 改名 / 隐藏 / 合并 / 拆开 / 站改名）：
 *
 *   造数：常驻广州 80 天（建立「家」锚点）+ 10-13 贺州/阳朔 3 天 + 11-05 桂林/龙脊 3 天，
 *   一张 1x1 PNG 当底图，扫完直接把 GPS 写进 photo_items（照片内容不参与断言）。
 *
 *   断言：列表与 state、落库行数与帧、改名在强制重算后仍在、隐藏可见性、
 *   合并的相邻校验与 alias（老 id 仍能跳）、拆开成两段、站改名进 place_names 缓存、
 *   帧接口、404。
 *
 * 为什么单独一个 smoke 而不是塞进 photo-smoke：那份样本没有 GPS，团数恒为 0，
 * P1 的四个纠错动作在那边没法真正跑一遍。
 *
 * 需 Electron 运行时（better-sqlite3 为 Electron ABI），脚本自动自举。
 * 用法：node tool/check/photo-journey-smoke.js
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
process.chdir(root);

const { startKernel } = require(path.join(root, 'tool', 'check', '_backend.js'));
const { sql } = require('kysely');

process.env.COLANAS_LOG_FILE = '0';

/** 1x1 PNG：只要 IHDR 合法就能被尺寸解析器识别 */
const PNG_1PX = Buffer.from(
  'iVBORw0KGgoAAAANSUhEUgAAAAEAAAABCAYAAAAfFcSJAAAADUlEQVR42mP8z8BQDwAEhQGAhKmMIQAAAABJRU5ErkJggg==',
  'base64',
);

const HOME = { lat: 23.129, lng: 113.264 };
const A = {
  hezhou: { lat: 24.4, lng: 111.55 },
  xijie: { lat: 24.78, lng: 110.49 },
  hotel: { lat: 24.772, lng: 110.5 },
  lijiang: { lat: 24.9, lng: 110.45 },
  xingping: { lat: 24.94, lng: 110.55 },
};
const B = {
  guilin: { lat: 25.27, lng: 110.29 },
  hotel: { lat: 25.28, lng: 110.3 },
  longji: { lat: 25.75, lng: 110.13 },
};

const pad = (n) => String(n).padStart(2, '0');
const plan = [];
let seq = 0;
function shot(mon, day, hh, mi, p) {
  seq += 1;
  plan.push({
    name: `IMG_2026${mon}${pad(day)}_${pad(hh)}${pad(mi)}${pad(seq % 60)}.png`,
    mon,
    day,
    hh,
    mi,
    ...p,
  });
}

// 常驻广州：9-20 ~ 12-10，每天 2 张（建立「家」锚点，否则两次出行会被并成一趟）
for (let d = 0; d < 80; d += 1) {
  const date = new Date(Date.UTC(2026, 8, 20 + d, 4, 0));
  for (const hh of [8, 19]) shot(pad(date.getUTCMonth() + 1), date.getUTCDate(), hh, 10, HOME);
}
// 第一趟：10-13 ~ 10-15 贺州 / 阳朔
shot('10', 13, 12, 30, A.hezhou);
shot('10', 13, 12, 40, A.hezhou);
for (let i = 0; i < 6; i += 1) shot('10', 13, 15, 5 + i * 8, A.xijie);
for (let i = 0; i < 4; i += 1) shot('10', 13, 20, 20 + i * 10, A.hotel);
for (let i = 0; i < 8; i += 1) shot('10', 14, 10, i * 7, A.lijiang);
for (let i = 0; i < 3; i += 1) shot('10', 14, 19, i * 12, A.hotel);
for (let i = 0; i < 6; i += 1) shot('10', 15, 11, i * 9, A.xingping);
shot('10', 15, 15, 5, A.hezhou);
shot('10', 15, 15, 20, A.hezhou);
shot('10', 15, 19, 40, HOME);
shot('10', 15, 19, 50, HOME);
// 本地短途：10-25 广州从化（离常驻点 ~55km，起终点都在广州市 → 用于验证「屏蔽家所在城市」）
const GZ_FAR = { lat: 23.55, lng: 113.59 };
shot('10', 25, 10, 0, GZ_FAR);
shot('10', 25, 10, 30, GZ_FAR);
shot('10', 25, 14, 0, { lat: 23.29, lng: 113.81 });
shot('10', 25, 14, 20, { lat: 23.29, lng: 113.81 });
// 第二趟：11-05 ~ 11-07 桂林 / 龙脊
shot('11', 5, 11, 30, B.guilin);
shot('11', 5, 11, 45, B.guilin);
for (let i = 0; i < 6; i += 1) shot('11', 5, 15, 5 + i * 8, B.longji);
for (let i = 0; i < 4; i += 1) shot('11', 5, 20, 10 + i * 10, B.hotel);
for (let i = 0; i < 8; i += 1) shot('11', 6, 10, i * 7, B.guilin);
for (let i = 0; i < 3; i += 1) shot('11', 6, 20, i * 12, B.hotel);
for (let i = 0; i < 5; i += 1) shot('11', 7, 11, i * 9, B.longji);
shot('11', 7, 16, 5, B.guilin);
shot('11', 7, 18, 40, HOME);
shot('11', 7, 18, 50, HOME);

const results = [];
function check(name, ok, detail) {
  results.push({ name, ok, detail: detail || '' });
  console.log(`${ok ? 'PASS' : 'FAIL'}  ${name}${detail ? '  ' + detail : ''}`);
}

const iso = (sec) => new Date(sec * 1000).toISOString().slice(0, 16);

/** 失败时把表掀开看一眼，省得靠猜 */
async function dumpTrips(k, tag) {
  const rows = (
    await sql`select id, stop_count, start_at, end_at, hidden, title_auto, title_override
                from photo_journey_trips order by start_at`.execute(k.db)
  ).rows;
  console.log(`[dump ${tag}]`);
  for (const r of rows) {
    console.log(
      `  ${r.id} | ${r.stop_count}站 | ${iso(r.start_at)}→${iso(r.end_at)} | hidden=${r.hidden} | ` +
        `${r.title_override || r.title_auto}`,
    );
  }
}

(async () => {
  const dataDir = fs.mkdtempSync(path.join(os.tmpdir(), 'colanas-journey-p1-'));
  const filesRoot = path.join(dataDir, 'files');
  const photos = path.join(filesRoot, 'photos');
  fs.mkdirSync(photos, { recursive: true });
  const seen = new Set();
  for (const p of plan) {
    let name = p.name;
    let i = 1;
    while (seen.has(name)) {
      name = p.name.replace('.png', `-${i}.png`);
      i += 1;
    }
    seen.add(name);
    fs.writeFileSync(path.join(photos, name), PNG_1PX);
  }

  process.env.COLANAS_DEV_TOKEN = '1';
  process.env.COLANAS_FILES_ROOT = filesRoot;
  process.env.COLANAS_JWT_SECRET = 'test-secret-0123456789abcdef';

  const k = await startKernel({ dataDir, port: 0, listen: false });
  const app = k.app;
  const tok = await app.inject({
    method: 'POST',
    url: '/api/v1/auth/dev-token',
    payload: { sub: 'u1', scopes: ['photo:read', 'photo:write', 'files:read'] },
  });
  const H = { authorization: 'Bearer ' + tok.json().token };
  const api = async (method, url, payload) => {
    const res = await app.inject({ method, url, headers: H, payload });
    return { code: res.statusCode, body: res.json() };
  };

  await api('POST', '/api/v1/photo/ai/config', { faceEnabled: false, placeEnabled: false });
  await api('POST', '/api/v1/photo/libraries', { name: 'Photos', path: '/photos' });
  await api('POST', '/api/v1/photo/scan', {});

  const { encode } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'geo', 'geohash.js'));
  for (const p of plan) {
    await sql`update photo_items set latitude = ${p.lat}, longitude = ${p.lng},
        geohash2 = ${encode(p.lat, p.lng, 2)}, geohash4 = ${encode(p.lat, p.lng, 4)},
        geohash5 = ${encode(p.lat, p.lng, 5)}, geohash6 = ${encode(p.lat, p.lng, 6)},
        geohash7 = ${encode(p.lat, p.lng, 7)}
        where rel_path like ${'%' + p.name.replace('.png', '%')}`.execute(k.db);
  }

  // ---- 1. 列表 + 落库 + state
  const list1 = await api('GET', '/api/v1/photo/journey/trips?limit=20');
  const trips = list1.body.items || [];
  check(
    'journey_list_ok',
    list1.code === 200 && trips.length >= 2,
    `trips=${trips.length} ${trips.map((t) => t.title + ':' + t.stopCount).join(' / ')}`,
  );

  const rows = (
    await sql`select id, hidden from photo_journey_trips order by start_at`.execute(k.db)
  ).rows;
  const st1 = await api('GET', '/api/v1/photo/journey/state');
  check(
    'journey_state_ok',
    st1.code === 200 &&
      st1.body.built === true &&
      st1.body.tripCount === rows.length &&
      !!st1.body.stamp,
    JSON.stringify(st1.body) + ` rows=${rows.length}`,
  );
  const frameCount = Number(
    (await sql`select count(*) as n from photo_journey_frames`.execute(k.db)).rows[0].n,
  );
  check(
    'journey_rows_written',
    rows.length >= trips.length && frameCount > 0,
    `rows=${rows.length} visible=${trips.length} frames=${frameCount}`,
  );

  const asc = (trips.slice().sort((a, b) => a.startAt - b.startAt))[0] ||
    (await api('GET', '/api/v1/photo/journey/trips?limit=50&includeHidden=true')).body.items[0];
  const t1 = asc;

  // ---- 2. 改名：强制重算后仍在
  const renamed = await api(
    'POST',
    `/api/v1/photo/journey/trips/${encodeURIComponent(t1.id)}/rename`,
    { title: '阳朔三日' },
  );
  await sql`delete from photo_journey_state where owner_id = ${'u1'}`.execute(k.db); // 强制重算
  const list2 = await api('GET', '/api/v1/photo/journey/trips?limit=50&includeHidden=true');
  const items2 = (list2.body.items || []).slice().sort((a, b) => a.startAt - b.startAt);
  const tA = items2.find((t) => t.title === '阳朔三日');
  check(
    'journey_rename_persist',
    renamed.code === 200 && !!tA,
    `${renamed.code} ${tA ? tA.id + ' stops=' + tA.stopCount : '重建后找不到这趟'}`,
  );

  // ---- 3. 隐藏：默认列表不出现，includeHidden 能看到，恢复后回来
  const tB = items2.filter((t) => t.id !== tA?.id).sort((a, b) => a.startAt - b.startAt).at(-1);
  const hid = await api(
    'POST',
    `/api/v1/photo/journey/trips/${encodeURIComponent(tB.id)}/hide`,
    { hidden: true },
  );
  const list3 = await api('GET', '/api/v1/photo/journey/trips?limit=50');
  const list3h = await api('GET', '/api/v1/photo/journey/trips?limit=50&includeHidden=true');
  const hiddenGone = !(list3.body.items || []).some((t) => t.id === tB.id);
  const hiddenShown = (list3h.body.items || []).some((t) => t.id === tB.id);
  await api('POST', `/api/v1/photo/journey/trips/${encodeURIComponent(tB.id)}/hide`, {
    hidden: false,
  });
  const list3r = await api('GET', '/api/v1/photo/journey/trips?limit=50');
  check(
    'journey_hide_visible',
    hid.code === 200 &&
      hiddenGone &&
      hiddenShown &&
      (list3r.body.items || []).some((t) => t.id === tB.id),
    `${hid.code} visible=${list3.body.items?.length} withHidden=${list3h.body.items?.length} restored=${list3r.body.items?.length}`,
  );

  // ---- 4. 合并：两趟相隔 21 天、无共同常驻点 → 不带 force 被拒；带 force 通过 + 老 id 走 alias
  const guard = await api('POST', '/api/v1/photo/journey/trips/merge', { tripIds: [tA.id, tB.id] });
  check(
    'journey_merge_guard',
    guard.code === 400 && guard.body.code === 'merge-not-adjacent',
    `${guard.code} ${guard.body.code}`,
  );
  const merged = await api('POST', '/api/v1/photo/journey/trips/merge', {
    tripIds: [tA.id, tB.id],
    force: true,
    title: '桂东北两趟',
  });
  const m = merged.body.trip;
  const old1 = await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(tA.id)}`);
  const old2 = await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(tB.id)}`);
  const mergeOk =
    merged.code === 200 &&
    !!m &&
    m.title === '桂东北两趟' &&
    m.stopCount === tA.stopCount + tB.stopCount &&
    m.startAt === Math.min(tA.startAt, tB.startAt) &&
    m.endAt === Math.max(tA.endAt, tB.endAt);
  if (!mergeOk) await dumpTrips(k, 'after-merge');
  check(
    'journey_merge_alias',
    mergeOk &&
      old1.code === 200 &&
      old1.body.trip?.id === m?.id &&
      old2.code === 200 &&
      old2.body.trip?.id === m?.id,
    `stops=${m?.stopCount}/${tA.stopCount + tB.stopCount} oldA→${old1.body.trip?.id} oldB→${old2.body.trip?.id} merged=${m?.id}`,
  );

  // ---- 4b. 打散：合并出来的趟 → 还原成合并前的两趟（unmerge）
  const dissolved = await api('POST', `/api/v1/photo/journey/trips/${encodeURIComponent(m.id)}/dissolve`);
  const dTrips = (dissolved.body.trips || []).slice().sort((a, b) => a.startAt - b.startAt);
  const dissolveOk =
    dissolved.code === 200 &&
    dissolved.body.mode === 'unmerge' &&
    dTrips.length === 2 &&
    dTrips[0].stopCount + dTrips[1].stopCount === m.stopCount &&
    dTrips[0].startAt === Math.min(tA.startAt, tB.startAt) &&
    dTrips[1].endAt === Math.max(tA.endAt, tB.endAt) &&
    dTrips.every((t) => t.title !== '桂东北两趟');
  if (!dissolveOk) console.log('[dissolve-unmerge]', dissolved.code, JSON.stringify(dissolved.body).slice(0, 500));
  check(
    'journey_dissolve_unmerge',
    dissolveOk,
    `${dissolved.code} mode=${dissolved.body.mode} trips=${dTrips.map((t) => `${t.id}[${t.stopCount}站]`).join(' + ')}`,
  );

  // 重新合并回一趟，给后面的「拆开」用例继续用
  const remerged = await api('POST', '/api/v1/photo/journey/trips/merge', {
    tripIds: dTrips.map((t) => t.id),
    force: true,
    title: '桂东北两趟',
  });
  const m2 = remerged.body.trip || m;

  // ---- 5. 拆开：切在第二个停留点之后，左半段沿用原 id，两段站数相加不变
  const detailM = await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(m2.id)}`);
  const stops = detailM.body.stops || [];
  const cut = stops.length >= 3 ? stops[1].arriveAt + 1800 : 0;
  const split = await api(
    'POST',
    `/api/v1/photo/journey/trips/${encodeURIComponent(m2.id)}/split`,
    { at: cut },
  );
  const two = split.body.trips || [];
  const splitOk =
    split.code === 200 &&
    two.length === 2 &&
    two[0].id === m2.id &&
    two[0].endAt <= two[1].startAt &&
    two[0].stopCount + two[1].stopCount === m2.stopCount;
  if (!splitOk) {
    console.log('[split]', split.code, JSON.stringify(split.body).slice(0, 400), 'cut=', iso(cut));
    await dumpTrips(k, 'after-split');
  }
  const listAfterSplit = await api('GET', '/api/v1/photo/journey/trips?limit=50');
  check(
    'journey_split_two',
    splitOk && (listAfterSplit.body.items || []).length >= 2,
    `${split.code} ${two.map((t) => `${t.id}[${t.stopCount}站]`).join(' + ')} ` +
      `合计=${two[0]?.stopCount + two[1]?.stopCount}/${m2.stopCount}`,
  );
  // 合并后又被拆过的趟不能再撤销合并：提示 dissolve-split
  const locked = await api('POST', `/api/v1/photo/journey/trips/${encodeURIComponent(two[0]?.id || m2.id)}/dissolve`);
  check(
    'journey_dissolve_locked_after_split',
    locked.code === 400 && locked.body.code === 'dissolve-split',
    `${locked.code} ${locked.body.code}`,
  );

  // ---- 6. 站改名：写进 place_names 缓存，强制重算后同 geohash5 仍是新名
  const target = two[0] || m;
  const detail = await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(target.id)}`);
  const stop0 = (detail.body.stops || [])[0];
  const stopRenamed = await api(
    'POST',
    `/api/v1/photo/journey/trips/${encodeURIComponent(target.id)}/stops/${encodeURIComponent(stop0.id)}/rename`,
    { name: '我们住的酒店' },
  );
  await sql`delete from photo_journey_state where owner_id = ${'u1'}`.execute(k.db); // 强制重算
  const detail2 = await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(target.id)}`);
  const same = (detail2.body.stops || []).find((s) => s.seq === stop0.seq);
  check(
    'journey_rename_stop_place_cache',
    stopRenamed.code === 200 && !!same && same.name === '我们住的酒店',
    `${stopRenamed.code} ${same?.name} @${same?.latitude},${same?.longitude}`,
  );

  // ---- 7. 帧接口 + 404
  const frames = await api(
    'GET',
    `/api/v1/photo/journey/trips/${encodeURIComponent(target.id)}/frames?limit=6`,
  );
  check(
    'journey_frames_ok',
    frames.code === 200 && (frames.body.items || []).length > 0,
    `total=${frames.body.total}`,
  );
  const miss = await api('GET', '/api/v1/photo/journey/trips/nope');
  check(
    'journey_trip_404',
    miss.code === 404 && miss.body.code === 'trip-not-found',
    JSON.stringify(miss.body),
  );

  // ---- 7b. 打散普通趟：按最长一段移动拆成两趟（split）
  const listForLocal = await api('GET', '/api/v1/photo/journey/trips?limit=100&includeHidden=true&minStops=1');
  const localTrip = (listForLocal.body.items || []).find((t) => {
    const inDay = t.startAt >= Date.UTC(2026, 9, 25) / 1000 && t.startAt < Date.UTC(2026, 9, 26) / 1000;
    return inDay && t.origin?.city === '广州市' && t.destination?.city === '广州市' && t.stopCount >= 2;
  });
  const localDissolved = localTrip
    ? await api('POST', `/api/v1/photo/journey/trips/${encodeURIComponent(localTrip.id)}/dissolve`)
    : { code: 0, body: {} };
  const localTwo = localDissolved.body.trips || [];
  check(
    'journey_dissolve_split_normal',
    !!localTrip &&
      localDissolved.code === 200 &&
      localDissolved.body.mode === 'split' &&
      localTwo.length === 2 &&
      localTwo[0].stopCount + localTwo[1].stopCount === localTrip.stopCount,
    localTrip
      ? `${localDissolved.code} ${localDissolved.body.code || ''} mode=${localDissolved.body.mode} ${localTwo.map((t) => `${t.id}[${t.stopCount}站]`).join(' + ')}/${localTrip.stopCount}`
      : '没找到 10-25 广州本地趟',
  );

  // ================= P1.5-D 跨库 / 用户隔离 =================
  //
  // 口径：`photo_library_scope` = 自己的库 ∪ 别人明确共享给我的库。
  // 所以「u2 的库」对 u1 天然不可见；只有 u1 主动把同一个物理目录加成库（复用 → 自动共享）才看得见。
  // 这里正好把两件事都验一遍：看不见时**不报错、只给空**；共享后同一趟能横跨两个库。
  const plan2 = [];
  const shot2 = (name, lat, lng) => plan2.push({ name, lat, lng });
  // 长沙短途（纯 u2 库）：共享后是 u1 眼里的独立一趟，撤销共享后应当整趟消失
  shot2('IMG_20261201_113000.png', 28.19, 112.98);
  shot2('IMG_20261201_114000.png', 28.19, 112.98);
  shot2('IMG_20261201_153000.png', 28.2, 113.0);
  shot2('IMG_20261201_201000.png', 28.2, 113.0);
  shot2('IMG_20261202_101000.png', 28.19, 112.98);
  shot2('IMG_20261202_181000.png', 28.19, 112.98);
  // 阳朔 10-15 中午：与 u1 第一趟同站同 geohash5 → 共享后同一趟跨两个库
  shot2('IMG_20261015_120100.png', A.xingping.lat, A.xingping.lng);
  shot2('IMG_20261015_121100.png', A.xingping.lat, A.xingping.lng);
  shot2('IMG_20261015_122100.png', A.xingping.lat, A.xingping.lng);

  const photos2 = path.join(filesRoot, 'photos2');
  fs.mkdirSync(photos2, { recursive: true });
  for (const p of plan2) fs.writeFileSync(path.join(photos2, p.name), PNG_1PX);

  const tok2 = await app.inject({
    method: 'POST',
    url: '/api/v1/auth/dev-token',
    payload: { sub: 'u2', scopes: ['photo:read', 'photo:write', 'files:read'] },
  });
  const H2 = { authorization: 'Bearer ' + tok2.json().token };
  const api2 = async (method, url, payload) => {
    const res = await app.inject({ method, url, headers: H2, payload });
    return { code: res.statusCode, body: res.json() };
  };

  await api2('POST', '/api/v1/photo/ai/config', { faceEnabled: false, placeEnabled: false });
  const lib2res = await api2('POST', '/api/v1/photo/libraries', { name: 'Bibi', path: '/photos2' });
  const lib2 = lib2res.body.id;
  const scan2 = await api2('POST', '/api/v1/photo/scan', { libraryId: lib2 });
  const { encode: enc } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'geo', 'geohash.js'));
  for (const p of plan2) {
    await sql`update photo_items set latitude = ${p.lat}, longitude = ${p.lng},
        geohash2 = ${enc(p.lat, p.lng, 2)}, geohash4 = ${enc(p.lat, p.lng, 4)},
        geohash5 = ${enc(p.lat, p.lng, 5)}, geohash6 = ${enc(p.lat, p.lng, 6)},
        geohash7 = ${enc(p.lat, p.lng, 7)}
        where rel_path like ${'%' + p.name.replace('.png', '%')}`.execute(k.db);
  }

  const libs1 = await api('GET', '/api/v1/photo/libraries');
  const lib1 = ((libs1.body.items || []).find((l) => !l.shared) || {}).id;
  const u1SeesLib2 = (libs1.body.items || []).some((l) => l.id === lib2);
  const u2list = await api2('GET', '/api/v1/photo/journey/trips?limit=50&minStops=1&includeHidden=true');
  const u2items = u2list.body.items || [];
  check(
    'journey_isolated_other_account',
    !!lib1 &&
      !u1SeesLib2 &&
      scan2.code === 200 &&
      u2items.length >= 1 &&
      u2items.every((t) => (t.libraryIds || []).length === 1 && t.libraryIds[0] === lib2),
    `lib1=${lib1} lib2=${lib2} scan=${scan2.code} u1SeesLib2=${u1SeesLib2} u2trips=${u2items.length} ` +
      `libIds=${JSON.stringify(u2items.map((t) => t.libraryIds))}`,
  );

  // 拿别人的库 id 直接查：不报 403/404，只给空（不给探测存在性的口子）
  const foreign = await api('GET', `/api/v1/photo/journey/trips?limit=50&libraryId=${encodeURIComponent(lib2)}`);
  const unknown = await api('GET', '/api/v1/photo/journey/trips?limit=50&libraryId=lib_does_not_exist');
  check(
    'journey_filter_foreign_library_empty',
    foreign.code === 200 &&
      (foreign.body.items || []).length === 0 &&
      Number(foreign.body.total) === 0 &&
      unknown.code === 200 &&
      (unknown.body.items || []).length === 0,
    `foreign=${foreign.code}/${foreign.body.items?.length} unknown=${unknown.code}/${unknown.body.items?.length}`,
  );

  // u1 把同一个物理目录加成库 = 复用 u2 的索引（shared），不是拷贝一份
  const reuse = await api('POST', '/api/v1/photo/libraries', { name: 'Bibi', path: '/photos2' });
  const listShared = await api(
    'GET',
    '/api/v1/photo/journey/trips?limit=50&minStops=1&includeHidden=true',
  );
  const sharedItems = listShared.body.items || [];
  const b2 = sharedItems.find((t) => t.libraryIds?.length === 1 && t.libraryIds[0] === lib2);
  check(
    'journey_shared_visible',
    reuse.code === 200 &&
      reuse.body.shared === true &&
      reuse.body.id === lib2 &&
      !!b2 &&
      b2.startAt >= Date.UTC(2026, 11, 1) / 1000 &&
      b2.startAt <= Date.UTC(2026, 11, 3) / 1000,
    `reuse=${reuse.code} shared=${reuse.body.shared} trip=${b2?.id}@${b2 ? iso(b2.startAt) : '-'}`,
  );

  // 跨库：u2 在阳朔同站拍的照片，被并进 u1 那一趟 → 同一趟两个来源库
  const spanning = sharedItems.find((t) => (t.libraryIds || []).length === 2);
  check(
    'journey_trip_spans_two_libraries',
    !!spanning && spanning.libraryIds.includes(lib1) && spanning.libraryIds.includes(lib2),
    spanning
      ? `${spanning.id} ${JSON.stringify(spanning.libraryIds)} ${spanning.stopCount}站`
      : `没有跨库的趟，样例=${JSON.stringify(sharedItems.map((t) => [t.id, t.libraryIds]))}`,
  );

  const f2 = await api('GET', `/api/v1/photo/journey/trips?limit=50&libraryId=${encodeURIComponent(lib2)}`);
  const f1 = await api('GET', `/api/v1/photo/journey/trips?limit=50&libraryId=${encodeURIComponent(lib1)}`);
  const f2items = f2.body.items || [];
  const f1items = f1.body.items || [];
  check(
    'journey_filter_by_library',
    f2.code === 200 &&
      f1.code === 200 &&
      f2items.length >= 1 &&
      f2items.every((t) => t.libraryIds.includes(lib2)) &&
      f1items.every((t) => t.libraryIds.includes(lib1)) &&
      sharedItems.length >= Math.max(f1items.length, f2items.length),
    `lib2=${f2items.length} lib1=${f1items.length} all=${sharedItems.length}`,
  );

  // 第二个账号也加上 u1 的共享库（同一批照片、同一批自然键）：旅程 id 必须按账号避让，
// 不能撞到 u1 的行导致 u2 列表 0 趟，也不能把 u1 的行改坏
  const u1BeforeShare2 = await api('GET', '/api/v1/photo/journey/trips?limit=50&minStops=1&includeHidden=true');
  const reuseLib1ByU2 = await api2('POST', '/api/v1/photo/libraries', { name: 'Photos', path: '/photos' });
  const u2Shared = await api2('GET', '/api/v1/photo/journey/trips?limit=50&minStops=1&includeHidden=true');
  const u2SharedItems = u2Shared.body.items || [];
  const u1AfterShare2 = await api('GET', '/api/v1/photo/journey/trips?limit=50&minStops=1&includeHidden=true');
  const ownerRows = (
    await sql`select owner_id, count(*) as n from photo_journey_trips where owner_id in ('u1','u2') group by owner_id`.execute(k.db)
  ).rows;
  const ownerCount = (id) => Number(ownerRows.find((r) => r.owner_id === id)?.n || 0);
  check(
    'journey_shared_account_not_zero',
    reuseLib1ByU2.code === 200 &&
      reuseLib1ByU2.body.shared === true &&
      u2Shared.code === 200 &&
      u2SharedItems.length >= u2items.length &&
      u2SharedItems.some((t) => (t.libraryIds || []).includes(lib1)) &&
      ownerCount('u1') > 0 &&
      ownerCount('u2') > 0 &&
      (u1AfterShare2.body.items || []).length === (u1BeforeShare2.body.items || []).length,
    `reuse=${reuseLib1ByU2.code} u2Items=${u2SharedItems.length}/${u2items.length} rows u1=${ownerCount('u1')} u2=${ownerCount('u2')}`,
  );

  // 撤销共享：u2 的库看不见了 → 纯 u2 的那趟整趟消失，并在 state 里记一笔（不是静默消失）
  const unshare = await api('POST', '/api/v1/photo/libraries/remove', { id: lib2 });
  const listAfterUnshare = await api('GET', '/api/v1/photo/journey/trips?limit=50&includeHidden=true');
  const st2 = await api('GET', '/api/v1/photo/journey/state');
  const afterItems = listAfterUnshare.body.items || [];
  const stillThere = afterItems.some((t) => t.id === b2?.id);
  const noForeignLib = afterItems.every((t) => !(t.libraryIds || []).includes(lib2));
  check(
    'journey_drop_after_unshare',
    unshare.code === 200 && !stillThere && noForeignLib && Number(st2.body.droppedTrips) >= 1,
    `unshare=${unshare.code} still=${stillThere} foreignLib=${!noForeignLib} dropped=${st2.body.droppedTrips}`,
  );

  // ================= P2：家城市设置 + 屏蔽家所在城市的本地旅程 =================
  const regions = await api('GET', '/api/v1/photo/journey/regions');
  const regionItems = regions.body.items || [];
  check(
    'journey_regions_ok',
    regions.code === 200 &&
      regionItems.length >= 30 &&
      regionItems.some((r) => r.province === '广东省' && r.cities.includes('广州市')),
    `provinces=${regionItems.length}`,
  );
  const badHome = await api('PUT', '/api/v1/photo/journey/home', { province: '火星省', city: '火星市' });
  check(
    'journey_home_invalid_400',
    badHome.code === 400 && badHome.body.code === 'home-invalid-region',
    `${badHome.code} ${badHome.body.code}`,
  );
  const home0 = await api('GET', '/api/v1/photo/journey/home');
  check(
    'journey_home_default_unset',
    home0.code === 200 && home0.body.configured === false && home0.body.block === false,
    JSON.stringify(home0.body),
  );
  const beforeHome = await api('GET', '/api/v1/photo/journey/trips?limit=100&includeHidden=true&minStops=1');
  const beforeHomeItems = beforeHome.body.items || [];
  const isGz = (t) => t.origin?.city === '广州市' && t.destination?.city === '广州市';
  const homeBeforeTrips = beforeHomeItems.filter(isGz);
  const setHome = await api('PUT', '/api/v1/photo/journey/home', { province: '广东省', city: '广州市' });
  const afterHome = await api('GET', '/api/v1/photo/journey/trips?limit=100&includeHidden=true&minStops=1');
  const homeAfterItems = afterHome.body.items || [];
  check(
    'journey_home_block_filters_city',
    setHome.code === 200 &&
      setHome.body.configured === true &&
      setHome.body.block === true &&
      homeBeforeTrips.length >= 1 &&
      homeAfterItems.every((t) => !isGz(t)) &&
      homeAfterItems.length === beforeHomeItems.length - homeBeforeTrips.length &&
      // 开启屏蔽后按家城市重新切分：家城市日常照直接不进旅程，不再靠列表后置隐藏
      Number(afterHome.body.hiddenByHome) === 0 &&
      homeAfterItems.some((t) => t.crossCity),
    `homeTrips=${homeBeforeTrips.length} before=${beforeHomeItems.length} after=${homeAfterItems.length} hiddenByHome=${afterHome.body.hiddenByHome}`,
  );
  // 出门旅程的详情 / 帧里不再出现家城市（广州）的站与照片
  const { locateInChina } = require(path.join(root, 'dist', 'src', 'modules', 'photo', 'geo', 'china.js'));
  const isHomeCoord = (lat, lng) => {
    const loc = locateInChina(Number(lat), Number(lng));
    return !!loc && loc.city === '广州市';
  };
  const awayTrip = homeAfterItems.find((t) => t.crossCity);
  const awayDetail = awayTrip
    ? await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(awayTrip.id)}`)
    : { code: 0, body: {} };
  const awayFrames = awayTrip
    ? await api('GET', `/api/v1/photo/journey/trips/${encodeURIComponent(awayTrip.id)}/frames?limit=200`)
    : { code: 0, body: {} };
  const awayStops = awayDetail.body.stops || [];
  const awayFrameItems = awayFrames.body.items || [];
  check(
    'journey_home_detail_strips_home',
    !!awayTrip &&
      awayDetail.code === 200 &&
      awayFrames.code === 200 &&
      awayStops.length >= 1 &&
      awayStops.every((s) => !isHomeCoord(s.latitude, s.longitude)) &&
      awayFrameItems.every((f) => f.latitude == null || f.longitude == null || !isHomeCoord(f.latitude, f.longitude)),
    `away=${awayTrip?.id} stops=${awayStops.length} frames=${awayFrameItems.length}`,
  );

  // 重新识别：清指纹重算，用户改过的名字 / 屏蔽结果仍在
  const rebuilt = await api('POST', '/api/v1/photo/journey/rebuild');
  const afterRebuild = await api('GET', '/api/v1/photo/journey/trips?limit=100&includeHidden=true&minStops=1');
  const rebuildItems = afterRebuild.body.items || [];
  check(
    'journey_rebuild_keeps_home_filter',
    rebuilt.code === 200 &&
      rebuilt.body.built === true &&
      Number(rebuilt.body.tripCount) >= 1 &&
      rebuildItems.length === homeAfterItems.length &&
      rebuildItems.every((t) => !isGz(t)) &&
      Number(afterRebuild.body.hiddenByHome) === Number(afterHome.body.hiddenByHome),
    `${rebuilt.code} trips=${rebuilt.body.tripCount} visible=${rebuildItems.length}/${homeAfterItems.length} hidden=${afterRebuild.body.hiddenByHome}`,
  );

  const homeOff = await api('PUT', '/api/v1/photo/journey/home', { province: '广东省', city: '广州市', block: false });
  const afterOff = await api('GET', '/api/v1/photo/journey/trips?limit=100&includeHidden=true&minStops=1');
  const offItems = afterOff.body.items || [];
  check(
    'journey_home_block_off_restores',
    homeOff.code === 200 &&
      homeOff.body.block === false &&
      offItems.length > homeAfterItems.length &&
      offItems.some((t) => isGz(t)) &&
      offItems.length >= beforeHomeItems.length - 1 &&
      Number(afterOff.body.hiddenByHome) === 0,
    `items=${offItems.length}/${beforeHomeItems.length} afterBlock=${homeAfterItems.length} hiddenByHome=${afterOff.body.hiddenByHome}`,
  );
  const u2home = await api2('GET', '/api/v1/photo/journey/home');
  check(
    'journey_home_isolated',
    u2home.code === 200 && u2home.body.configured === false,
    JSON.stringify(u2home.body),
  );

  const failed = results.filter((r) => !r.ok);
  console.log(`\n[summary] ${results.length - failed.length}/${results.length} passed`);
  if (failed.length) console.log('失败项：', failed.map((f) => f.name).join(', '));

  await app.close();
  try {
    fs.rmSync(dataDir, { recursive: true, force: true });
  } catch {
    // 临时目录删不掉不影响结论
  }
  process.exit(failed.length ? 1 : 0);
})().catch((e) => {
  console.error(e);
  process.exit(1);
});
