import { sql } from 'kysely';
import type { KernelApi } from '../../../../kernel/types';
import { encode, haversineKm } from '../geo/geohash';
import {
  buildTrips,
  modeOf,
  summarizeTrip,
  type BuiltTrip,
  type StopLike,
  type TripFrame,
  type TripStop,
} from './cluster';
import { loadPhotos, loadStamp, type RawPhoto } from './skeleton';

/**
 * 旅程骨架落库（P1）。
 *
 * 分工：
 *   - 算：`buildTrips` 仍然是唯一的切分实现（P0 已验收），这里只负责「要不要算」；
 *   - 存：trips / stops / frames 三张表，读接口全部走表；
 *   - 改：用户的合并 / 拆分存成**配方**（按时间窗而不是 id），每次重算后幂等重放，
 *         所以新照片进来不会把用户的改动洗掉；
 *   - 稳：老 id → 新 id 走 alias，合并前的链接还能跳。
 *
 * 为什么不挂「扫描完成回调」：扫描会中断、同一来源目录多账号共享，回调口径很难统一；
 * 指纹法在任何一个读入口都自洽（与 `growth.ts` 的 `ensureBuilt` 同一套思路）。
 */

export interface JourneyScope {
  uid: string;
  libraryId?: string;
}

/**
 * 骨架结构版本：升它 = 让所有旧行重算一次。
 * 2 = 加了 `library_ids_json`（P1.5-D），旧行的 '[]' 不能用来做库筛选。
 * 3 = 配置了家城市时按行政区划剔除家城市日常、过滤截屏、旧配方（合并/拆分）一次性打散后重算。
 * 4 = 多账号共享同一相册库时，旅程 id 按账号避让（主键是全局唯一的 id，撞车会让后来者列表为 0）。
 */
const STATE_VERSION = 4;

export interface TripRow {
  id: string;
  natural_key: string;
  owner_id: string;
  library_id: string;
  start_at: number;
  end_at: number;
  days: number;
  nights: number;
  km: number;
  photo_count: number;
  stop_count: number;
  mode: string;
  origin_json: string;
  destination_json: string;
  place_chain_json: string;
  cover_path: string;
  inferred_count: number;
  cross_city: number;
  one_day: number;
  title_auto: string;
  title_override: string;
  hidden: number;
  fingerprint: string;
  /** 这一趟横跨的可见库（JSON 数组字符串），P1.5-D */
  library_ids_json: string;
  created_at: number;
  updated_at: number;
}

export interface StopRow {
  trip_id: string;
  id: string;
  owner_id: string;
  seq: number;
  name: string;
  name_override: string;
  place: string;
  latitude: number;
  longitude: number;
  arrive_at: number;
  leave_at: number;
  dwell_min: number;
  photo_count: number;
  kind: string;
  inferred: number;
  cover_path: string;
}

export interface FrameRow {
  trip_id: string;
  id: string;
  owner_id: string;
  at: number;
  path: string;
  latitude: number | null;
  longitude: number | null;
  stop_id: string;
  leg_seq: number;
  place_name: string;
  inferred: number;
  media_kind: string;
  width: number | null;
  height: number | null;
}

export interface TripOpRow {
  id: string;
  owner_id: string;
  kind: string;
  payload_json: string;
  result_trip_id: string;
  created_at: number;
}

const nowSec = () => Math.floor(Date.now() / 1000);

const ymdOf = (sec: number): string => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}`;
};

const r6 = (n: number) => Math.round(n * 1e6) / 1e6;

/** 自然键：P0 的 id 规则，用来做「同一趟」的初判 */
function naturalKeyOf(trip: { startAt: number; endAt: number; stops: StopLike[] }): string {
  const first = trip.stops[0];
  const cell = first ? encode(first.latitude, first.longitude, 5) : 'nogeo';
  return `${ymdOf(trip.startAt)}_${cell || 'nogeo'}_${ymdOf(trip.endAt)}`;
}

function fingerprintOf(trip: BuiltTrip): string {
  return [
    trip.photoCount,
    trip.stopCount,
    trip.startAt,
    trip.endAt,
    Math.round(trip.km * 10),
    trip.coverPath,
    // 库集变了也要重写行：新共享进来的库会让同一趟多出一个来源
    trip.libraryIds.join(','),
  ].join('|');
}

function overlapRatio(aStart: number, aEnd: number, bStart: number, bEnd: number): number {
  const overlap = Math.min(aEnd, bEnd) - Math.max(aStart, bStart);
  if (overlap <= 0) return 0;
  const min = Math.max(1, Math.min(aEnd - aStart, bEnd - bStart));
  return overlap / min;
}

/* ------------------------------------------------------------------ */
/* 操作配方：合并 / 拆分                                                */
/* ------------------------------------------------------------------ */

interface MemberMeta {
  start: number;
  end: number;
  photoCount: number;
  inferredCount: number;
  libraryIds: string[];
}
interface MergePayload {
  ranges: Array<[number, number]>;
  title?: string;
  members?: MemberMeta[];
}
interface SplitPayload {
  range: [number, number];
  at: number;
  /** 拆开后保留给左半段的 id（就是用户原来那趟的 id，URL 不变） */
  tripId?: string;
}
interface UnmergePayload {
  mergeOpId: string;
  ranges: Array<[number, number]>;
  members?: MemberMeta[];
}

/**
 * 一趟 Trip 对某个时间窗的覆盖度：`overlap / 窗宽`。
 * 用窗宽而不是两者较短的那个做分母 —— 否则一个被窗口完全包住的短趟也能拿满分，
 * 会把「已合并的大趟」挤掉（拆分时甚至会把相邻的短途错当成目标）。
 */
function coverageOf(trip: { startAt: number; endAt: number }, start: number, end: number) {
  const span = Math.max(1, end - start);
  const overlap = Math.min(trip.endAt, end) - Math.max(trip.startAt, start);
  return {
    score: overlap <= 0 ? 0 : overlap / span,
    span: trip.endAt - trip.startAt,
  };
}

/** 找覆盖这个时间窗的那一趟；同分时取**跨度更大**的（合并结果优先于其中的某一段） */
function bestMatch(trips: BuiltTrip[], start: number, end: number): BuiltTrip | null {
  let best: BuiltTrip | null = null;
  let bestScore = 0;
  let bestSpan = -1;
  for (const t of trips) {
    const c = coverageOf(t, start, end);
    if (c.score > bestScore + 1e-9 || (Math.abs(c.score - bestScore) <= 1e-9 && c.span > bestSpan)) {
      best = t;
      bestScore = c.score;
      bestSpan = c.span;
    }
  }
  return bestScore >= 0.5 ? best : null;
}

/** 合并若干趟：站按时间重排、帧按旧站号映射到新站号，汇总交给 summarizeTrip */
function mergeTrips(members: BuiltTrip[], title?: string): BuiltTrip {
  const sorted = members.slice().sort((a, b) => a.startAt - b.startAt);
  const stops: TripStop[] = [];
  const frames: TripFrame[] = [];
  const stopIdMap = new Map<string, string>();

  for (const trip of sorted) {
    for (const stop of trip.stops) {
      const newId = String(stops.length + 1);
      stopIdMap.set(`${trip.id}:${stop.id}`, newId);
      stops.push({ ...stop, id: newId, seq: stops.length + 1, photos: [] });
    }
    for (const frame of trip.frames) {
      const key = `${trip.id}:${frame.stopId}`;
      frames.push({
        ...frame,
        stopId: frame.stopId ? stopIdMap.get(key) ?? '' : '',
      });
    }
  }

  const photoCount = sorted.reduce((n, t) => n + t.photoCount, 0);
  const inferredCount = sorted.reduce((n, t) => n + t.inferredCount, 0);
  // 站上的 photos 已被清空，库集只能靠源趟并起来
  const libraryIds = [...new Set(sorted.flatMap((t) => t.libraryIds))].sort();
  const merged = summarizeTrip({
    stops,
    frames,
    photoCount,
    inferredCount,
    titleOverride: title,
    libraryIds,
  });
  merged.id = sorted[0].id;
  merged.pinned = true;
  merged.folded = false;
  return merged;
}

/**
 * 打散的「撤销合并」：把合并出来的大趟按成员时间窗拆回原来的各趟。
 * 站按 arriveAt 落进对应的成员窗（前后留 5 分钟容差），帧按 stopId 归属（移动段帧按时间窗）。
 */
function unmergeTrip(merged: BuiltTrip, payload: UnmergePayload): BuiltTrip[] {
  const ranges = Array.isArray(payload.ranges) ? payload.ranges : [];
  if (ranges.length < 2 || merged.stops.length === 0) return [merged];
  const buckets: TripStop[][] = ranges.map(() => []);
  for (const stop of merged.stops) {
    let idx = ranges.findIndex(([s, e]) => stop.arriveAt >= s - 300 && stop.arriveAt <= e + 300);
    if (idx < 0) {
      let best = 0;
      let bestDist = Infinity;
      ranges.forEach(([s, e], k) => {
        const d = stop.arriveAt < s ? s - stop.arriveAt : stop.arriveAt > e ? stop.arriveAt - e : 0;
        if (d < bestDist) {
          bestDist = d;
          best = k;
        }
      });
      idx = best;
    }
    buckets[idx].push(stop);
  }
  const out: BuiltTrip[] = [];
  buckets.forEach((bucket, i) => {
    if (bucket.length === 0) return;
    const sortedStops = bucket.slice().sort((a, b) => a.arriveAt - b.arriveAt);
    const idMap = new Map<string, string>();
    const stops: TripStop[] = sortedStops.map((s, k) => {
      const id = String(k + 1);
      idMap.set(s.id, id);
      return { ...s, id, seq: k + 1, photos: [] };
    });
    const minAt = Math.min(...sortedStops.map((s) => s.arriveAt));
    const maxAt = Math.max(...sortedStops.map((s) => s.leaveAt));
    const frames: TripFrame[] = [];
    for (const f of merged.frames) {
      if (f.stopId) {
        const mapped = idMap.get(f.stopId);
        if (!mapped) continue;
        frames.push({ ...f, stopId: mapped });
      } else if (f.at >= minAt && f.at <= maxAt) {
        frames.push({ ...f, stopId: '' });
      }
    }
    const meta = payload.members?.[i];
    const trip = summarizeTrip({
      stops,
      frames,
      photoCount: meta?.photoCount ?? sortedStops.reduce((n, s) => n + (s.photoCount || 0), 0),
      inferredCount: meta?.inferredCount ?? 0,
      libraryIds: meta?.libraryIds ?? merged.libraryIds,
    });
    trip.id = i === 0 ? merged.id : `${merged.id}_${Math.floor(Number(ranges[i][0])).toString(36)}`;
    trip.pinned = true;
    trip.folded = false;
    out.push(trip);
  });
  return out.length > 0 ? out : [merged];
}

/** 按时刻拆开一趟；两侧各至少一站，否则返回 null（路由给 400） */
function splitTrip(
  trip: BuiltTrip,
  at: number,
  photos: RawPhoto[],
  keepId?: string,
): [BuiltTrip, BuiltTrip] | null {
  const leftRaw = trip.stops.filter((s) => s.arriveAt < at);
  const rightRaw = trip.stops.filter((s) => s.arriveAt >= at);
  if (leftRaw.length === 0 || rightRaw.length === 0) return null;

  const countIn = (from: number, to: number) =>
    photos.filter((p) => p.takenAt >= from && p.takenAt <= to).length;

  const side = (raw: TripStop[], start: number, end: number, leftFrames: TripFrame[]): BuiltTrip => {
    const map = new Map<string, string>();
    const stops: TripStop[] = raw.map((s, i) => {
      const id = String(i + 1);
      map.set(s.id, id);
      return { ...s, id, seq: i + 1, photos: [] };
    });
    const frames = leftFrames.map((f) => ({
      ...f,
      stopId: f.stopId ? map.get(f.stopId) ?? '' : '',
    }));
    // 拆开的两半各按自己的时间窗算库集（照片还留着，不必整趟复制）
    const libSet = new Set<string>();
    for (const p of photos) {
      if (p.takenAt >= start && p.takenAt <= end && p.libraryId) libSet.add(p.libraryId);
    }
    const out = summarizeTrip({
      stops,
      frames,
      photoCount: countIn(start, end),
      libraryIds: [...libSet].sort(),
    });
    out.id = trip.id;
    return out;
  };

  const left = side(leftRaw, trip.startAt, at, trip.frames.filter((f) => f.at < at));
  const right = side(rightRaw, at, trip.endAt, trip.frames.filter((f) => f.at >= at));
  // 左半段沿用原 id（老链接 / 分享链接不失效）；右半段用「原 id + 拆分时刻的 base36」，
  // 既确定（重放同一次拆分会算出同一个 id，幂等），又不会和别的拆分撞号
  left.id = keepId || trip.id;
  right.id = `${left.id}_${at.toString(36)}`;
  left.pinned = true;
  right.pinned = true;
  return [left, right];
}

function applyOps(trips: BuiltTrip[], ops: TripOpRow[], photos: RawPhoto[]): BuiltTrip[] {
  const parse = (text: string): MergePayload | SplitPayload | null => {
    try {
      return JSON.parse(text || '{}') as MergePayload | SplitPayload;
    } catch {
      return null;
    }
  };
  let out = trips;
  for (const op of ops) {
    const payload = parse(op.payload_json);
    if (!payload) continue;

    if (op.kind === 'merge') {
      const ranges = (payload as MergePayload).ranges || [];
      const members: BuiltTrip[] = [];
      for (const [start, end] of ranges) {
        const hit = bestMatch(out, start, end);
        if (hit && !members.includes(hit)) members.push(hit);
      }
      // 已经并过就别再并（幂等）
      if (members.length < 2) continue;
      const merged = mergeTrips(members, (payload as MergePayload).title);
      out = out.filter((t) => !members.includes(t)).concat(merged);
    } else if (op.kind === 'split') {
      const { range, at } = payload as SplitPayload;
      const trip = range ? bestMatch(out, range[0], range[1]) : null;
      if (!trip) continue;
      // 已经拆过（窗口现在被两趟各占一半）就别再拆：只对「整窗由一趟覆盖」生效
      if (coverageOf(trip, range[0], range[1]).score < 0.98) continue;
      // at 落在这趟的头尾 10 分钟内：已经拆过或没意义
      if (at <= trip.startAt + 600 || at >= trip.endAt - 600) continue;
      const pair = splitTrip(trip, at, photos, (payload as SplitPayload).tripId);
      if (!pair) continue;
      out = out.filter((t) => t !== trip).concat(pair);
    } else if (op.kind === 'unmerge') {
      const p = payload as UnmergePayload;
      const ranges = Array.isArray(p.ranges) ? p.ranges : [];
      if (ranges.length < 2) continue;
      const start = Math.min(...ranges.map((r) => Number(r[0])));
      const end = Math.max(...ranges.map((r) => Number(r[1])));
      const target = bestMatch(out, start, end);
      // 只对「整段仍由同一趟覆盖」生效：后来又被拆过就跳过（不硬拆）
      if (!target || coverageOf(target, start, end).score < 0.9) continue;
      const members = unmergeTrip(target, p);
      if (members.length < 2) continue;
      out = out.filter((t) => t !== target).concat(members);
    }
  }
  return out.sort((a, b) => b.startAt - a.startAt);
}

/* ------------------------------------------------------------------ */
/* 落库                                                                */
/* ------------------------------------------------------------------ */

async function persist(
  k: KernelApi,
  scope: JourneyScope,
  trips: BuiltTrip[],
  stamp: string,
): Promise<void> {
  const owner = scope.uid;
  const existing = (
    await sql<{
      id: string;
      natural_key: string;
      start_at: number;
      end_at: number;
      fingerprint: string;
      title_override: string;
      hidden: number;
      library_ids_json: string;
    }>`
      select id, natural_key, start_at, end_at, fingerprint, title_override, hidden, library_ids_json
        from photo_journey_trips where owner_id = ${owner}
    `.execute(k.db)
  ).rows;

  // 其他账号已占用的旅程 id（同一相册库被多个账号共享时，自然键会算出同一个 id；
  // 表主键是全局唯一的 id，不避让的话 on conflict(id) 会改到别人的行，自己列表反而 0 趟）
  const foreignIds = new Set(
    (
      await sql<{ id: string }>`
        select id from photo_journey_trips where owner_id <> ${owner}
      `.execute(k.db)
    ).rows.map((r) => String(r.id)),
  );

  // 当前账号能看见的库（自己的 + 共享给我的）：老行里出现「看不见的库」= 共享被撤销 / 库被删
  const visibleLibs = new Set(
    (
      await sql<{ id: string }>`
        select id from photo_library_scope where owner_id = ${owner}
      `.execute(k.db)
    ).rows.map((r) => String(r.id)),
  );

  const placeNames = new Map(
    (
      await sql<{ geohash5: string; name: string }>`
        select geohash5, name from photo_journey_place_names where owner_id = ${owner}
      `.execute(k.db)
    ).rows.map((r) => [String(r.geohash5), String(r.name)]),
  );

  const used = new Set<string>();
  const taken = new Set<string>(existing.map((r) => r.natural_key));
  const keyCount = new Map<string, number>();
  interface PlanItem {
    trip: BuiltTrip;
    id: string;
    match: (typeof existing)[number] | null;
    /** 算出来的自然键，用来和老行比对 */
    baseKey: string;
    /** 真正写进表的键：同一批撞键时加 `~n` */
    naturalKey: string;
  }
  const plan: PlanItem[] = [];

  for (const trip of trips) {
    const baseKey = naturalKeyOf(trip);
    let match = existing.find((r) => !used.has(r.id) && r.id === trip.id) ?? null;
    if (!match && !trip.pinned) match = existing.find((r) => !used.has(r.id) && r.natural_key === baseKey) ?? null;
    if (!match && !trip.pinned) {
      let best: (typeof existing)[number] | null = null;
      let bestRatio = 0;
      for (const r of existing) {
        if (used.has(r.id)) continue;
        const ratio = overlapRatio(r.start_at, r.end_at, trip.startAt, trip.endAt);
        if (ratio > bestRatio) {
          bestRatio = ratio;
          best = r;
        }
      }
      // 时间重叠 ≥60% 视为同一趟：新照片把起点提前一晚不该变成另一趟。
      // 合并 / 拆分产物的 id 是点名指定的，不走这条兜底（否则半趟会被大趟抢走 id）
      if (bestRatio >= 0.6) match = best;
    }
    // 同一批里两趟可能算出同一个自然键（同一天的两段短途）：加序号区分。
    // 顺序来自 buildTrips，稳定，所以下次重算仍落在同一行
    const nth = (keyCount.get(baseKey) ?? 0) + 1;
    keyCount.set(baseKey, nth);
    const naturalKey = nth === 1 ? baseKey : `${baseKey}~${nth}`;

    // 新行默认用算出来的自然键当 id；合并 / 拆分会在 trip.id 上放一个明确的 id（原 id / 右半段 id），
    // 那种情况必须沿用它，否则用户的链接和重放算出来的 id 对不上
    let id = match?.id ?? (trip.id || baseKey);
    if (!match && (foreignIds.has(id) || taken.has(id) || used.has(id))) {
      const tag = owner.replace(/[^a-zA-Z0-9]/g, '').slice(0, 6) || 'u';
      let n = 2;
      let candidate = `${id}_${tag}`;
      while (foreignIds.has(candidate) || taken.has(candidate) || used.has(candidate)) {
        candidate = `${id}_${tag}${n}`;
        n += 1;
      }
      id = candidate;
    }
    used.add(id);
    taken.add(naturalKey);
    plan.push({ trip, id, match, baseKey, naturalKey });
  }

  const plannedIds = new Set(plan.map((p) => p.id));

  // 阶段一：要原地改自然键的老行先把键挪开，否则唯一索引会挡住后面的 upsert
  for (const item of plan) {
    const old = item.match;
    if (old && old.natural_key !== item.naturalKey) {
      await sql`update photo_journey_trips set natural_key = ${`tmp#${old.id}`} where id = ${old.id}`.execute(k.db);
    }
  }

  // 阶段二：落选的老行先按时间重叠挂到新行上做 alias，再删（自然键随之释放）
  let dropped = 0;
  for (const row of existing) {
    if (plannedIds.has(row.id)) continue;
    const hit =
      plan.find((p) => p.baseKey === row.natural_key || p.naturalKey === row.natural_key) ??
      plan
        .map((p) => ({ p, ratio: overlapRatio(row.start_at, row.end_at, p.trip.startAt, p.trip.endAt) }))
        .sort((a, b) => b.ratio - a.ratio)[0]?.p;
    if (hit) {
      await sql`
        insert into photo_journey_trip_alias (owner_id, alias_id, trip_id, created_at)
        values (${owner}, ${row.id}, ${hit.id}, ${nowSec()})
        on conflict(owner_id, alias_id) do update set trip_id = excluded.trip_id
      `.execute(k.db);
      await sql`
        insert into photo_journey_trip_alias (owner_id, alias_id, trip_id, created_at)
        values (${owner}, ${row.natural_key}, ${hit.id}, ${nowSec()})
        on conflict(owner_id, alias_id) do update set trip_id = excluded.trip_id
      `.execute(k.db);
    }
    await sql`delete from photo_journey_stops where trip_id = ${row.id} and owner_id = ${owner}`.execute(k.db);
    await sql`delete from photo_journey_frames where trip_id = ${row.id} and owner_id = ${owner}`.execute(k.db);
    await sql`delete from photo_journey_trips where id = ${row.id} and owner_id = ${owner}`.execute(k.db);
    // 只有「这趟涉及的库现在看不见了」才算丢了一趟（普通合并 / 重算不算），
    // 这样 `droppedTrips > 0` 就能当「共享被撤销，有旅程没了」的提示信号
    let oldLibs: string[] = [];
    try {
      const parsed = JSON.parse(String(row.library_ids_json || '[]')) as unknown;
      if (Array.isArray(parsed)) oldLibs = parsed.map((x) => String(x));
    } catch {
      oldLibs = [];
    }
    if (oldLibs.some((id) => !visibleLibs.has(id))) dropped += 1;
  }

  for (const item of plan) {
    const { trip, id, match, naturalKey } = item;
    const changed = !match || match.fingerprint !== fingerprintOf(trip) || match.natural_key !== naturalKey;

    // 自然键漂移（起点提前一晚 / 合并）：老键留一条 alias
    if (match && match.natural_key !== naturalKey) {
      await sql`
        insert into photo_journey_trip_alias (owner_id, alias_id, trip_id, created_at)
        values (${owner}, ${match.natural_key}, ${id}, ${nowSec()})
        on conflict(owner_id, alias_id) do update set trip_id = excluded.trip_id
      `.execute(k.db);
    }

    if (!changed) continue;

    await sql`
      insert into photo_journey_trips (
        id, natural_key, owner_id, library_id, library_ids_json,
        start_at, end_at, days, nights, km,
        photo_count, stop_count, mode, origin_json, destination_json, place_chain_json,
        cover_path, inferred_count, cross_city, one_day, title_auto, title_override,
        hidden, fingerprint, version, created_at, updated_at
      ) values (
        ${id}, ${naturalKey}, ${owner}, ${trip.libraryIds[0] ?? ''}, ${JSON.stringify(trip.libraryIds)},
        ${trip.startAt}, ${trip.endAt},
        ${trip.days}, ${trip.nights}, ${trip.km}, ${trip.photoCount}, ${trip.stopCount},
        ${trip.mode}, ${JSON.stringify(trip.origin)}, ${JSON.stringify(trip.destination)},
        ${JSON.stringify(trip.placeChain)}, ${trip.coverPath}, ${trip.inferredCount},
        ${trip.crossCity ? 1 : 0}, ${trip.oneDay ? 1 : 0}, ${trip.title}, '',
        ${match?.hidden ?? 0}, ${fingerprintOf(trip)}, ${1},
        ${nowSec()}, ${nowSec()}
      )
      on conflict(id) do update set
        natural_key = excluded.natural_key,
        library_id = excluded.library_id,
        library_ids_json = excluded.library_ids_json,
        start_at = excluded.start_at,
        end_at = excluded.end_at,
        days = excluded.days,
        nights = excluded.nights,
        km = excluded.km,
        photo_count = excluded.photo_count,
        stop_count = excluded.stop_count,
        mode = excluded.mode,
        origin_json = excluded.origin_json,
        destination_json = excluded.destination_json,
        place_chain_json = excluded.place_chain_json,
        cover_path = excluded.cover_path,
        inferred_count = excluded.inferred_count,
        cross_city = excluded.cross_city,
        one_day = excluded.one_day,
        title_auto = excluded.title_auto,
        fingerprint = excluded.fingerprint,
        updated_at = excluded.updated_at
    `.execute(k.db);

    await sql`delete from photo_journey_stops where trip_id = ${id} and owner_id = ${owner}`.execute(k.db);
    await sql`delete from photo_journey_frames where trip_id = ${id} and owner_id = ${owner}`.execute(k.db);

    for (const stop of trip.stops) {
      const cell = encode(stop.latitude, stop.longitude, 5);
      const override = placeNames.get(cell) || '';
      const name = override || stop.name;
      await sql`
        insert into photo_journey_stops (
          trip_id, id, owner_id, seq, name, name_override, place, latitude, longitude,
          arrive_at, leave_at, dwell_min, photo_count, kind, inferred, cover_path
        ) values (
          ${id}, ${stop.id}, ${owner}, ${stop.seq}, ${name}, ${override}, ${stop.place},
          ${r6(stop.latitude)}, ${r6(stop.longitude)}, ${stop.arriveAt}, ${stop.leaveAt},
          ${stop.dwellMin}, ${stop.photoCount}, ${stop.kind}, ${stop.inferred ? 1 : 0},
          ${stop.coverPath}
        )
        on conflict(trip_id, id) do update set
          seq = excluded.seq, name = excluded.name, name_override = excluded.name_override,
          place = excluded.place, latitude = excluded.latitude, longitude = excluded.longitude,
          arrive_at = excluded.arrive_at, leave_at = excluded.leave_at,
          dwell_min = excluded.dwell_min, photo_count = excluded.photo_count,
          kind = excluded.kind, inferred = excluded.inferred, cover_path = excluded.cover_path
      `.execute(k.db);
    }

    for (const frame of trip.frames) {
      await sql`
        insert into photo_journey_frames (
          trip_id, id, owner_id, at, path, latitude, longitude, stop_id, leg_seq,
          place_name, inferred, media_kind, width, height
        ) values (
          ${id}, ${frame.id}, ${owner}, ${frame.at}, ${frame.path},
          ${frame.latitude ?? null}, ${frame.longitude ?? null}, ${frame.stopId}, ${frame.legSeq},
          ${frame.placeName}, ${frame.inferred ? 1 : 0}, ${frame.mediaKind},
          ${frame.width ?? null}, ${frame.height ?? null}
        )
        on conflict(trip_id, id) do update set
          at = excluded.at, path = excluded.path, latitude = excluded.latitude,
          longitude = excluded.longitude, stop_id = excluded.stop_id,
          leg_seq = excluded.leg_seq, place_name = excluded.place_name,
          inferred = excluded.inferred, media_kind = excluded.media_kind,
          width = excluded.width, height = excluded.height
      `.execute(k.db);
    }
  }

  await sql`
    insert into photo_journey_state (owner_id, library_id, stamp, trip_count, built_at, version, last_error, dropped_trips)
    values (${owner}, ${scope.libraryId || ''}, ${stamp}, ${trips.length}, ${nowSec()}, 1, '', ${dropped})
    on conflict(owner_id, library_id) do update set
      stamp = excluded.stamp, trip_count = excluded.trip_count,
      built_at = excluded.built_at, version = photo_journey_state.version + 1,
      last_error = '', dropped_trips = excluded.dropped_trips
  `.execute(k.db);
}

const inflight = new Map<string, Promise<boolean>>();

/**
 * 确保某个账号的 Trip 已经在表里且是最新的。
 * 返回是否真的重算过（false = 指纹没变 / 命中并发去重）。
 */
export async function ensureBuilt(k: KernelApi, scope: JourneyScope): Promise<boolean> {
  const key = `${scope.uid}|${scope.libraryId || ''}`;
  const running = inflight.get(key);
  if (running) return running;

  const run = (async (): Promise<boolean> => {
    try {
      // 指纹里带上结构版本：升级后旧行必须整批重算一次（v2 → v3 还要打散旧合并配方）
      const home = await getHome(k, scope.uid);
      const homeCity = home && home.block && home.city ? { province: home.province, city: home.city } : null;
      const stamp = `${await loadStamp(k, { uid: scope.uid, libraryId: scope.libraryId })}|v${STATE_VERSION}|h:${homeCity ? `${homeCity.province}/${homeCity.city}` : ''}`;
      const state = (
        await sql<{ stamp: string; version: number }>`
          select stamp, version from photo_journey_state
           where owner_id = ${scope.uid} and library_id = ${scope.libraryId || ''}
        `.execute(k.db)
      ).rows[0];
      // 旧结构（v2 及更早）的派生数据：用户已授权打散旧合并，真正按原始照片重新识别
      const legacy = !!state && Number(state.version) > 0 && !String(state.stamp).includes(`|v${STATE_VERSION}|`);
      if (legacy) {
        await clearJourneyDerived(k, scope.uid);
      } else if (state && Number(state.version) > 0 && String(state.stamp) === stamp) {
        return false;
      }

      const photos = await loadPhotos(k, { uid: scope.uid, libraryId: scope.libraryId });
      const gps: RawPhoto[] = [];
      const noGps: RawPhoto[] = [];
      for (const p of photos) {
        if (p.lat != null && p.lng != null) gps.push(p);
        else noGps.push(p);
      }
      // 落库要保留全部趟（含只有 1 站的短途），折叠由列表接口按 minStops 决定
      let trips = buildTrips(gps, noGps, { minStops: 1, homeCity });

      // 按插入顺序重放：created_at 只到秒，合并和拆开常常落在同一秒，
      // 靠 id 后缀排会乱序（拆开先跑 → 合并不成立）。rowid 是稳定的插入序
      const ops = (
        await sql<TripOpRow>`
          select id, owner_id, kind, payload_json, result_trip_id, created_at
            from photo_journey_trip_ops
           where owner_id = ${scope.uid}
           order by created_at asc, rowid asc
        `.execute(k.db)
      ).rows;
      if (ops.length > 0) trips = applyOps(trips, ops, photos);

      await persist(k, scope, trips, stamp);
      return true;
    } catch (err) {
      // 写失败不能把读路径也拖垮：记下错误，接口退到现算
      const message = err instanceof Error ? err.message : String(err);
      try {
        await sql`
          insert into photo_journey_state (owner_id, library_id, stamp, trip_count, built_at, version, last_error)
          values (${scope.uid}, ${scope.libraryId || ''}, '', 0, ${nowSec()}, 0, ${message.slice(0, 500)})
          on conflict(owner_id, library_id) do update set last_error = excluded.last_error
        `.execute(k.db);
      } catch {
        // 连状态都写不进去就算了，不要让异常冒泡
      }
      return false;
    } finally {
      inflight.delete(key);
    }
  })();

  inflight.set(key, run);
  return run;
}

/* ------------------------------------------------------------------ */
/* 读表                                                                */
/* ------------------------------------------------------------------ */

export async function listTripRows(
  k: KernelApi,
  opts: {
    uid: string;
    from?: number | null;
    to?: number | null;
    includeHidden?: boolean;
    /** 只看某一趟「来源库」包含该库的旅程；调用方负责先确认这个库在 scope 内 */
    libraryId?: string | null;
  },
): Promise<TripRow[]> {
  let where = sql`owner_id = ${opts.uid}`;
  if (!opts.includeHidden) where = sql`${where} and hidden = 0`;
  if (opts.from != null) where = sql`${where} and end_at >= ${opts.from}`;
  if (opts.to != null) where = sql`${where} and start_at <= ${opts.to}`;
  // json_each 而不是 like：库 id 可能有前缀包含关系（`lib_a` 是 `lib_ab` 的前缀）
  if (opts.libraryId) {
    where = sql`${where} and exists (
      select 1 from json_each(photo_journey_trips.library_ids_json) je
       where je.value = ${opts.libraryId}
    )`;
  }
  const rows = (await sql<TripRow>`select * from photo_journey_trips where ${where}`.execute(k.db)).rows;
  return rows;
}

/**
 * 这个库在当前账号的可见范围内吗（自己的 + 别人共享给我的）。
 *
 * 只认 `photo_library_scope` 视图：它是全库唯一的可见性口径。
 * 调用方拿到 false 时**必须**按「没有内容」处理（空列表），不要回 403/404 ——
 * 否则就成了「这个库存在 / 不是你的」的探测口。
 */
export async function isLibraryVisible(k: KernelApi, uid: string, libraryId: string): Promise<boolean> {
  const row = (
    await sql<{ one: number }>`
      select 1 as one from photo_library_scope
       where owner_id = ${uid} and id = ${libraryId} limit 1
    `.execute(k.db)
  ).rows[0];
  return Boolean(row);
}

/** id 解析：先按主键，再按 alias（合并 / 拆分前的老链接） */export async function resolveTripId(k: KernelApi, uid: string, id: string): Promise<string> {
  const hit = (
    await sql<{ id: string }>`select id from photo_journey_trips where owner_id = ${uid} and id = ${id}`.execute(k.db)
  ).rows[0];
  if (hit) return String(hit.id);
  const alias = (
    await sql<{ trip_id: string }>`
      select trip_id from photo_journey_trip_alias where owner_id = ${uid} and alias_id = ${id}
    `.execute(k.db)
  ).rows[0];
  return alias ? String(alias.trip_id) : '';
}

export async function getTripRow(k: KernelApi, uid: string, id: string): Promise<TripRow | null> {
  const real = await resolveTripId(k, uid, id);
  if (!real) return null;
  return (
    (await sql<TripRow>`select * from photo_journey_trips where owner_id = ${uid} and id = ${real}`.execute(k.db))
      .rows[0] ?? null
  );
}

export async function stopsOf(k: KernelApi, tripId: string): Promise<StopRow[]> {
  return (
    await sql<StopRow>`
      select * from photo_journey_stops where trip_id = ${tripId} order by seq asc
    `.execute(k.db)
  ).rows;
}

export async function framesOf(k: KernelApi, tripId: string): Promise<FrameRow[]> {
  return (
    await sql<FrameRow>`
      select * from photo_journey_frames where trip_id = ${tripId} order by at asc, id asc
    `.execute(k.db)
  ).rows;
}

/** 行 → 接口摘要；folded 由请求的 minStops 现算（同一趟在不同筛选下折叠状态不同） */
export function summaryOfRow(row: TripRow, minStops: number) {
  const parse = <T>(text: string, fallback: T): T => {
    try {
      return JSON.parse(text) as T;
    } catch {
      return fallback;
    }
  };
  return {
    id: String(row.id),
    title: String(row.title_override || row.title_auto),
    startAt: Number(row.start_at),
    endAt: Number(row.end_at),
    days: Number(row.days),
    nights: Number(row.nights),
    km: Number(row.km),
    photoCount: Number(row.photo_count),
    stopCount: Number(row.stop_count),
    origin: parse(row.origin_json, { name: '', city: '', province: '', latitude: 0, longitude: 0 }),
    destination: parse(row.destination_json, { name: '', city: '', province: '', latitude: 0, longitude: 0 }),
    placeChain: parse<string[]>(row.place_chain_json, []),
    coverPath: String(row.cover_path || ''),
    mode: String(row.mode || 'unknown'),
    inferredCount: Number(row.inferred_count || 0),
    crossCity: Number(row.cross_city) === 1,
    oneDay: Number(row.one_day) === 1,
    folded: Number(row.stop_count) < minStops,
    hidden: Number(row.hidden) === 1,
    libraryIds: parse<string[]>(String(row.library_ids_json || '[]'), []).map((x) => String(x)),
  };
}

/** 移动段不落库：由相邻站的两端点现推（③ 明确不做轨迹还原） */
export function legsOfStops(stops: StopRow[]) {
  const legs = [];
  for (let i = 1; i < stops.length; i += 1) {
    const prev = stops[i - 1];
    const cur = stops[i];
    const km = haversineKm(Number(prev.latitude), Number(prev.longitude), Number(cur.latitude), Number(cur.longitude));
    legs.push({
      seq: i,
      fromStopId: String(prev.id),
      toStopId: String(cur.id),
      departAt: Number(prev.leave_at),
      arriveAt: Number(cur.arrive_at),
      km: Math.round(km * 10) / 10,
      mode: modeOf(km, Number(prev.leave_at), Number(cur.arrive_at)),
      path: [
        { latitude: Number(prev.latitude), longitude: Number(prev.longitude) },
        { latitude: Number(cur.latitude), longitude: Number(cur.longitude) },
      ],
      photoCount: 0,
    });
  }
  return legs;
}

export function stopToJson(row: StopRow) {
  return {
    id: String(row.id),
    seq: Number(row.seq),
    name: String(row.name_override || row.name),
    place: String(row.place || ''),
    latitude: Number(row.latitude),
    longitude: Number(row.longitude),
    arriveAt: Number(row.arrive_at),
    leaveAt: Number(row.leave_at),
    dwellMin: Number(row.dwell_min),
    photoCount: Number(row.photo_count),
    kind: String(row.kind || 'city'),
    inferred: Number(row.inferred) === 1,
    coverPath: String(row.cover_path || ''),
  };
}

export function frameToJson(row: FrameRow) {
  return {
    id: String(row.id),
    at: Number(row.at),
    path: String(row.path),
    latitude: row.latitude == null ? undefined : Number(row.latitude),
    longitude: row.longitude == null ? undefined : Number(row.longitude),
    stopId: String(row.stop_id || ''),
    legSeq: Number(row.leg_seq || 0),
    placeName: String(row.place_name || ''),
    inferred: Number(row.inferred) === 1,
    mediaKind: String(row.media_kind || 'image'),
    width: row.width == null ? undefined : Number(row.width),
    height: row.height == null ? undefined : Number(row.height),
  };
}

/* ------------------------------------------------------------------ */
/* 用户操作                                                            */
/* ------------------------------------------------------------------ */

export async function setTripTitle(k: KernelApi, uid: string, id: string, title: string): Promise<boolean> {
  const real = await resolveTripId(k, uid, id);
  if (!real) return false;
  await sql`
    update photo_journey_trips set title_override = ${title}, updated_at = ${nowSec()}
     where owner_id = ${uid} and id = ${real}
  `.execute(k.db);
  return true;
}

/** 清除一趟的自定义标题（打散撤销合并时，合并时写的自定义标题不该留在其中一段上） */
export async function clearTripTitle(k: KernelApi, uid: string, id: string): Promise<void> {
  const real = await resolveTripId(k, uid, id);
  if (!real) return;
  await sql`
    update photo_journey_trips set title_override = '', updated_at = ${nowSec()}
     where owner_id = ${uid} and id = ${real}
  `.execute(k.db);
}

export interface HomeSetting {
  province: string;
  city: string;
  block: boolean;
}

export async function getHome(k: KernelApi, uid: string): Promise<HomeSetting | null> {
  const row = (
    await sql<{ province: string; city: string; block: number }>`
      select province, city, block from photo_journey_home where owner_id = ${uid}
    `.execute(k.db)
  ).rows[0];
  if (!row) return null;
  return { province: String(row.province || ''), city: String(row.city || ''), block: Number(row.block) !== 0 };
}

export async function setHome(k: KernelApi, uid: string, home: HomeSetting): Promise<HomeSetting> {
  const province = String(home.province || '').trim();
  const city = String(home.city || '').trim();
  const block = home.block ? 1 : 0;
  await sql`
    insert into photo_journey_home (owner_id, province, city, block, updated_at)
    values (${uid}, ${province}, ${city}, ${block}, ${nowSec()})
    on conflict(owner_id) do update set
      province = excluded.province,
      city = excluded.city,
      block = excluded.block,
      updated_at = excluded.updated_at
  `.execute(k.db);
  return { province, city, block: block === 1 };
}

export async function setTripHidden(k: KernelApi, uid: string, id: string, hidden: boolean): Promise<boolean> {
  const real = await resolveTripId(k, uid, id);
  if (!real) return false;
  await sql`
    update photo_journey_trips set hidden = ${hidden ? 1 : 0}, updated_at = ${nowSec()}
     where owner_id = ${uid} and id = ${real}
  `.execute(k.db);
  return true;
}

/**
 * 站改名：同时写 `photo_journey_place_names`。
 * 记住的是**这一格**（geohash5 ≈ 4.9km）的展示名，下次重建同一景点直接复用。
 */
export async function renameStop(
  k: KernelApi,
  uid: string,
  tripId: string,
  stopId: string,
  name: string,
): Promise<StopRow | null> {
  const real = await resolveTripId(k, uid, tripId);
  if (!real) return null;
  const stop = (
    await sql<StopRow>`
      select * from photo_journey_stops where trip_id = ${real} and id = ${stopId}
    `.execute(k.db)
  ).rows[0];
  if (!stop) return null;
  const cell = encode(Number(stop.latitude), Number(stop.longitude), 5);
  await sql`
    update photo_journey_stops set name = ${name}, name_override = ${name}
     where trip_id = ${real} and id = ${stopId}
  `.execute(k.db);
  if (cell) {
    await sql`
      insert into photo_journey_place_names (owner_id, geohash5, name, updated_at)
      values (${uid}, ${cell}, ${name}, ${nowSec()})
      on conflict(owner_id, geohash5) do update set name = excluded.name, updated_at = excluded.updated_at
    `.execute(k.db);
  }
  return { ...stop, name, name_override: name };
}

/** 合并：只记配方 + 让缓存失效，真正合并由下一次 ensureBuilt 重放（幂等、可回放） */
export async function addMergeOp(
  k: KernelApi,
  uid: string,
  ranges: Array<[number, number]>,
  title?: string,
  members?: MemberMeta[],
): Promise<void> {
  await sql`
    insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
    values (${`op_${uid}_${nowSec()}_${Math.random().toString(36).slice(2, 8)}`}, ${uid}, 'merge',
            ${JSON.stringify({ ranges, title: title || '', members: members || [] })}, '', ${nowSec()})
  `.execute(k.db);
  await invalidate(k, uid);
}

/** 打散（撤销合并）：追加一条配方，重放时把合并结果按成员窗拆回原样（不删历史配方） */
export async function addUnmergeOp(
  k: KernelApi,
  uid: string,
  payload: UnmergePayload,
): Promise<void> {
  await sql`
    insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
    values (${`op_${uid}_${nowSec()}_${Math.random().toString(36).slice(2, 8)}`}, ${uid}, 'unmerge',
            ${JSON.stringify(payload)}, '', ${nowSec()})
  `.execute(k.db);
  await invalidate(k, uid);
}

/** 按插入顺序列全部操作配方（打散接口用来判断这趟是不是合并产物、之后有没有被再拆过） */
export async function listOps(k: KernelApi, uid: string): Promise<TripOpRow[]> {
  return (
    await sql<TripOpRow>`
      select id, owner_id, kind, payload_json, result_trip_id, created_at
        from photo_journey_trip_ops
       where owner_id = ${uid}
       order by created_at asc, rowid asc
    `.execute(k.db)
  ).rows;
}

export async function addSplitOp(
  k: KernelApi,
  uid: string,
  range: [number, number],
  at: number,
  tripId?: string,
): Promise<void> {
  await sql`
    insert into photo_journey_trip_ops (id, owner_id, kind, payload_json, result_trip_id, created_at)
    values (${`op_${uid}_${nowSec()}_${Math.random().toString(36).slice(2, 8)}`}, ${uid}, 'split',
            ${JSON.stringify({ range, at, tripId: tripId || '' })}, '', ${nowSec()})
  `.execute(k.db);
  await invalidate(k, uid);
}

/** 某个账号全部旅程的停靠点（按 trip_id 分组；列表做「是否都在家城市」判定时一次查完） */
export async function allStopsOfOwner(k: KernelApi, uid: string): Promise<Record<string, StopRow[]>> {
  const rows = (
    await sql<StopRow & { trip_id: string }>`
      select s.* from photo_journey_stops s
        join photo_journey_trips t on t.id = s.trip_id
       where t.owner_id = ${uid}
    `.execute(k.db)
  ).rows;
  const out: Record<string, StopRow[]> = {};
  for (const row of rows) {
    const id = String(row.trip_id);
    (out[id] ??= []).push(row);
  }
  return out;
}

/** 让下一次 ensureBuilt 全量重算（保留旧行与配方，只清状态指纹） */
export async function resetJourneyState(k: KernelApi, uid: string): Promise<void> {
  await sql`delete from photo_journey_state where owner_id = ${uid}`.execute(k.db);
}

/**
 * 「重新识别」：真正从原始照片重来 —— 清掉旧旅程行、旧链接别名、
 * 合并 / 拆分 / 打散配方（用户已授权的打散）和状态指纹；家设置与站名记忆保留。
 */
export async function clearJourneyDerived(k: KernelApi, uid: string): Promise<void> {
  await sql`delete from photo_journey_frames where owner_id = ${uid}`.execute(k.db);
  await sql`delete from photo_journey_stops where owner_id = ${uid}`.execute(k.db);
  await sql`delete from photo_journey_trips where owner_id = ${uid}`.execute(k.db);
  await sql`delete from photo_journey_trip_alias where owner_id = ${uid}`.execute(k.db);
  await sql`delete from photo_journey_trip_ops where owner_id = ${uid}`.execute(k.db);
  await sql`delete from photo_journey_state where owner_id = ${uid}`.execute(k.db);
}

/** 让下一次 ensureBuilt 重算：清掉指纹即可，不删数据（读不到新结果时还有旧行兜底） */
async function invalidate(k: KernelApi, uid: string): Promise<void> {
  await sql`
    update photo_journey_state set stamp = '', version = 0 where owner_id = ${uid}
  `.execute(k.db);
}

export async function stateOf(k: KernelApi, uid: string) {
  const row = (
    await sql<{
      stamp: string;
      trip_count: number;
      built_at: number;
      version: number;
      last_error: string;
      dropped_trips: number;
    }>`
      select stamp, trip_count, built_at, version, last_error, dropped_trips
        from photo_journey_state where owner_id = ${uid} and library_id = ''
    `.execute(k.db)
  ).rows[0];
  return {
    stamp: String(row?.stamp || ''),
    tripCount: Number(row?.trip_count || 0),
    builtAt: Number(row?.built_at || 0),
    built: Number(row?.version || 0) > 0,
    lastError: String(row?.last_error || ''),
    droppedTrips: Number(row?.dropped_trips || 0),
  };
}

/** 操作留痕：复用通用可撤销操作日志，出问题能查「谁在哪一刻拆的」 */
export async function logJourneyOp(
  k: KernelApi,
  uid: string,
  kind: string,
  itemIds: string[],
  detail: Record<string, unknown>,
): Promise<void> {
  await sql`
    insert into photo_operation_log (id, uid, kind, item_ids, prev_json, created_at)
    values (${`log_${uid}_${nowSec()}_${Math.random().toString(36).slice(2, 8)}`}, ${uid}, ${kind},
            ${JSON.stringify(itemIds)}, ${JSON.stringify([detail])}, ${nowSec()})
  `.execute(k.db);
}

/** P0 现算路径：表写失败时兜底，保证页面不至于空一屏 */
export async function buildLive(k: KernelApi, scope: JourneyScope): Promise<BuiltTrip[]> {
  const photos = await loadPhotos(k, { uid: scope.uid, libraryId: scope.libraryId });
  const gps: RawPhoto[] = [];
  const noGps: RawPhoto[] = [];
  for (const p of photos) {
    if (p.lat != null && p.lng != null) gps.push(p);
    else noGps.push(p);
  }
  const home = await getHome(k, scope.uid);
  const homeCity = home && home.block && home.city ? { province: home.province, city: home.city } : null;
  const trips = buildTrips(gps, noGps, { minStops: 1, homeCity });
  const ops = (
    await sql<TripOpRow>`
      select id, owner_id, kind, payload_json, result_trip_id, created_at
        from photo_journey_trip_ops where owner_id = ${scope.uid} order by created_at asc, rowid asc
    `.execute(k.db)
  ).rows;
  return ops.length > 0 ? applyOps(trips, ops, photos) : trips;
}
