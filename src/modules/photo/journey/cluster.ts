import { encode, haversineKm } from '../geo/geohash';
import { locateInChina } from '../geo/china';
import { placeNamesOf, stopLabelOf, tripTitleOf, type PlaceNames } from './naming';
import type { RawPhoto } from './skeleton';

/**
 * 第二步：把照片序列重建成 Trip（一趟出行）→ Stop（停留点）→ Leg（移动段）。
 *
 * 三个判据各自独立、都可解释（对应设计稿 ④ / ⑤.3 / ⑤.4 / ⑤.5）：
 *   ① 切 Trip：离家 / 回家（40 / 30 km 滞回），没有常驻点就退到「8h + 15km」；
 *   ② 切 Stop：空间半径 + 时间连续性，半径随已收张数自适应（0.4 / 0.8 / 1.5 km）；
 *   ③ 交通方式：按顺序逐条命中，不靠速度区间互斥（区间大量重叠）。
 *
 * 刻意**不做**的事：轨迹还原。Leg 只存两端点画直线虚线 —— 照片不是 GPS 记录仪，
 * 两点之间画曲线就是在编造那一段路。
 */

const HOUR = 3600;
const DAY = 86_400;

export const JOURNEY_THRESHOLDS = {
  /** 常驻点：出现 ≥5 天，且占活跃天数 ≥15%（旅行多的用户常驻格占比也会偏低，不能因此判不出家） */
  homeMinDays: 5,
  homeDayRatio: 0.15,
  /** 离家 / 回圈（滞回，避免边界抖动把一趟切成两趟） */
  leaveHomeKm: 40,
  returnHomeKm: 30,
  /** 同一趟里超过 30 天没照片就拆上下两次出行 */
  tripMaxGapSec: 30 * DAY,
  /** 无常驻点时的兜底切分 */
  gapSplitSec: 8 * HOUR,
  gapSplitKm: 15,
  /** Stop：时间连续窗口 3h，半径按张数自适应 */
  stopGapSec: 3 * HOUR,
  radiusSmallKm: 0.4,
  radiusMidKm: 0.8,
  radiusBigKm: 1.5,
  /** 成站门槛：≥2 张，或停留 ≥2h（开会只拍一张也要认） */
  stopMinPhotos: 2,
  stopMinDwellSec: 2 * HOUR,
  /** 收尾：最后一张之后补 15 分钟尾巴 */
  dwellTailSec: 15 * 60,
  /** 合并：相邻两站 <300m 且间隔 <30min */
  mergeKm: 0.3,
  mergeGapSec: 30 * 60,
  /** 过夜：停留 ≥4h 且是当天最后一站 */
  lodgingSec: 4 * HOUR,
  /** 无 GPS 归并：24h 内找不到锚点就丢弃，不硬塞 */
  noGpsWindowSec: 24 * HOUR,
  /** 代表照片：每站 ≤12 张，每段 ≤2 张 */
  framesPerStop: 12,
  framesPerLeg: 2,
} as const;

export interface TripStop {
  id: string;
  seq: number;
  name: string;
  place: string;
  latitude: number;
  longitude: number;
  arriveAt: number;
  leaveAt: number;
  dwellMin: number;
  photoCount: number;
  kind: string;
  inferred: boolean;
  coverPath: string;
  /** 内部用：这一站的照片（已排序） */
  photos: RawPhoto[];
}

export interface TripLeg {
  seq: number;
  fromStopId: string;
  toStopId: string;
  departAt: number;
  arriveAt: number;
  km: number;
  mode: string;
  path: Array<{ latitude: number; longitude: number }>;
  photoCount: number;
  photos: RawPhoto[];
}

export interface TripFrame {
  id: string;
  at: number;
  path: string;
  latitude?: number;
  longitude?: number;
  stopId: string;
  legSeq: number;
  placeName: string;
  inferred: boolean;
  mediaKind: string;
  width?: number;
  height?: number;
}

export interface BuiltTrip {
  id: string;
  title: string;
  /**
   * id 由合并 / 拆分指定（不是算出来的自然键）：
   * 落库时只按 id 认领，不允许再被「时间重叠」规则改配到别的老行上。
   */
  pinned?: boolean;
  startAt: number;
  endAt: number;
  days: number;
  nights: number;
  km: number;
  photoCount: number;
  stopCount: number;
  origin: PlaceNames & { latitude: number; longitude: number };
  destination: PlaceNames & { latitude: number; longitude: number };
  placeChain: string[];
  coverPath: string;
  mode: string;
  inferredCount: number;
  crossCity: boolean;
  oneDay: boolean;
  folded: boolean;
  stops: TripStop[];
  legs: TripLeg[];
  frames: TripFrame[];
  /** 这一趟的照片横跨哪几个**可见**库（自己的 + 共享给我的），排序去重；P1.5-D */
  libraryIds: string[];
}

const dayIndexOf = (sec: number): number => {
  const d = new Date(sec * 1000);
  return Math.floor(Date.UTC(d.getFullYear(), d.getMonth(), d.getDate()) / 86_400_000);
};

/**
 * 按经度粗算时区（秒）：`round(lng / 15)`。
 *
 * 照片只存 epoch，EXIF 的 `OffsetTimeOriginal` 在扫描阶段被丢掉了，
 * 一律按服务器时区算日界，出国行程会出现「5 天 6 夜」这种明显错的天数。
 * 经度法误差 ≤ 1 小时，只用来算天数 / 夜数 / 一日往返，不动时间轴。
 */
export const tzOffsetOfLng = (lng: number): number => Math.round(lng / 15) * 3600;

const dayIndexAt = (sec: number, offsetSec: number): number =>
  Math.floor((sec + offsetSec) / 86_400);

const cellOf = (p: RawPhoto, precision: number): string =>
  p.geohash5.length >= precision ? p.geohash5.slice(0, precision) : encode(Number(p.lat), Number(p.lng), precision);

/** 经纬度统一到 6 位小数：均值会带出 24.900000000000002 这种噪声 */
const r6 = (n: number): number => Math.round(n * 1e6) / 1e6;

const mean = (list: RawPhoto[]): { lat: number; lng: number } => {  let lat = 0;
  let lng = 0;
  for (const p of list) {
    lat += Number(p.lat);
    lng += Number(p.lng);
  }
  return { lat: lat / list.length, lng: lng / list.length };
};
/** 常驻点：出现天数最多的 5km 格；判不出来就返回 null（退成纯空间规则） */
export function homeAnchorOf(photos: RawPhoto[]): { lat: number; lng: number } | null {
  const gps = photos.filter((p) => p.lat != null && p.lng != null);
  if (gps.length < 20) return null;
  const days = new Map<string, Set<number>>();
  const allDays = new Set<number>();
  for (const p of gps) {
    const cell = cellOf(p, 4);
    const day = dayIndexOf(p.takenAt);
    allDays.add(day);
    let set = days.get(cell);
    if (!set) {
      set = new Set();
      days.set(cell, set);
    }
    set.add(day);
  }
  let bestCell = '';
  let bestDays = 0;
  for (const [cell, set] of days) {
    if (set.size > bestDays) {
      bestCell = cell;
      bestDays = set.size;
    }
  }
  if (!bestCell || bestDays < JOURNEY_THRESHOLDS.homeMinDays) return null;
  if (bestDays / Math.max(1, allDays.size) < JOURNEY_THRESHOLDS.homeDayRatio) return null;
  return mean(gps.filter((p) => cellOf(p, 4) === bestCell));
}

export interface HomeCityHint {
  province: string;
  city: string;
}

const locationCache = new Map<string, { province: string; city: string } | null>();
const locationOfPhoto = (p: RawPhoto): { province: string; city: string } | null => {
  const key = p.geohash5 || encode(Number(p.lat), Number(p.lng), 5);
  const hit = locationCache.get(key);
  if (hit !== undefined) return hit;
  const loc = locateInChina(Number(p.lat), Number(p.lng));
  const out = loc ? { province: loc.province, city: loc.city || loc.province } : null;
  if (locationCache.size > 20000) locationCache.clear();
  locationCache.set(key, out);
  return out;
};

/** 照片是否在家城市（用行政区划判定，不靠离家距离：同城远郊的日常照也属于「在家」） */
export function isInHomeCity(p: RawPhoto, home: HomeCityHint): boolean {
  if (!home.city) return false;
  const loc = locationOfPhoto(p);
  if (!loc) return false;
  if (loc.city !== home.city) return false;
  if (home.province && loc.province && loc.province !== home.province) return false;
  return true;
}

/** 切 Trip。配置了家城市（开启屏蔽时）按「离开 / 回到家的城市」切，并把家城市日常完全排除；否则按常驻点，没有常驻点退到「8h + 15km」 */
export function splitTrips(
  photos: RawPhoto[],
  home: { lat: number; lng: number } | null,
  homeCity?: HomeCityHint | null,
): RawPhoto[][] {
  const gps = photos
    .filter((p) => p.lat != null && p.lng != null)
    .sort((a, b) => a.takenAt - b.takenAt || a.id.localeCompare(b.id));
  if (gps.length === 0) return [];

  const out: RawPhoto[][] = [];
  let cur: RawPhoto[] | null = null;

  if (homeCity && homeCity.city) {
    // 明确的「家城市」：家城市里的照片属于日常，不进任何一趟；
    // 只有离开家城市后的照片才成趟，拍到任意一张家城市照片（或超过 30 天断档）就收尾。
    for (const p of gps) {
      if (isInHomeCity(p, homeCity)) {
        if (cur) {
          out.push(cur);
          cur = null;
        }
        continue;
      }
      if (!cur) {
        cur = [p];
        continue;
      }
      const last = cur[cur.length - 1];
      if (p.takenAt - last.takenAt > JOURNEY_THRESHOLDS.tripMaxGapSec) {
        out.push(cur);
        cur = [p];
        continue;
      }
      cur.push(p);
    }
    if (cur) out.push(cur);
    return out;
  }

  if (home) {
    for (const p of gps) {
      const d = haversineKm(Number(p.lat), Number(p.lng), home.lat, home.lng);
      if (!cur) {
        // 圈内照片不算任何一趟（本地短行由「当天有出行」的另一条路径表达，P0 不生成）
        if (d > JOURNEY_THRESHOLDS.leaveHomeKm) cur = [p];
        continue;
      }
      const last = cur[cur.length - 1];
      if (p.takenAt - last.takenAt > JOURNEY_THRESHOLDS.tripMaxGapSec) {
        out.push(cur);
        cur = d > JOURNEY_THRESHOLDS.leaveHomeKm ? [p] : null;
        continue;
      }
      if (d <= JOURNEY_THRESHOLDS.returnHomeKm) {
        out.push(cur);
        cur = null;
        continue;
      }
      cur.push(p);
    }
    if (cur) out.push(cur);
    return out;
  }

  // 无常驻点：长时间断档 + 明显位移才切开
  cur = [gps[0]];
  for (let i = 1; i < gps.length; i += 1) {
    const p = gps[i];
    const prev = cur[cur.length - 1];
    const gap = p.takenAt - prev.takenAt;
    const moved = haversineKm(Number(prev.lat), Number(prev.lng), Number(p.lat), Number(p.lng));
    if (gap > JOURNEY_THRESHOLDS.tripMaxGapSec) {
      out.push(cur);
      cur = [p];
      continue;
    }
    if (gap > JOURNEY_THRESHOLDS.gapSplitSec && moved > JOURNEY_THRESHOLDS.gapSplitKm) {
      out.push(cur);
      cur = [p];
      continue;
    }
    cur.push(p);
  }
  if (cur.length > 0) out.push(cur);
  return out;
}

interface StopDraft {
  photos: RawPhoto[];
  lat: number;
  lng: number;
  firstAt: number;
  lastAt: number;
}

const radiusFor = (n: number): number =>
  n >= 8
    ? JOURNEY_THRESHOLDS.radiusBigKm
    : n >= 3
      ? JOURNEY_THRESHOLDS.radiusMidKm
      : JOURNEY_THRESHOLDS.radiusSmallKm;

function absorb(draft: StopDraft, p: RawPhoto): void {
  const n = draft.photos.length;
  draft.photos.push(p);
  draft.lat = (draft.lat * n + Number(p.lat)) / (n + 1);
  draft.lng = (draft.lng * n + Number(p.lng)) / (n + 1);
  draft.lastAt = p.takenAt;
}

function draftOf(p: RawPhoto): StopDraft {
  return { photos: [p], lat: Number(p.lat), lng: Number(p.lng), firstAt: p.takenAt, lastAt: p.takenAt };
}

/** 切 Stop：贪心 + 半径自适应。不用 DBSCAN 的理由见设计稿 ⑤.4（时间维度会串站） */
export function clusterStops(tripPhotos: RawPhoto[]): StopDraft[] {
  const drafts: StopDraft[] = [];
  let cur: StopDraft | null = null;
  for (const p of tripPhotos) {
    if (!cur) {
      cur = draftOf(p);
      continue;
    }
    const gap = p.takenAt - cur.lastAt;
    const d = haversineKm(cur.lat, cur.lng, Number(p.lat), Number(p.lng));
    if (gap <= JOURNEY_THRESHOLDS.stopGapSec && d <= radiusFor(cur.photos.length)) {
      absorb(cur, p);
    } else {
      drafts.push(cur);
      cur = draftOf(p);
    }
  }
  if (cur) drafts.push(cur);

  // 合并：同一商圈走回来不该拆成两个点
  const merged: StopDraft[] = [];
  for (const d of drafts) {
    const last = merged[merged.length - 1];
    if (
      last &&
      haversineKm(last.lat, last.lng, d.lat, d.lng) < JOURNEY_THRESHOLDS.mergeKm &&
      d.firstAt - last.lastAt < JOURNEY_THRESHOLDS.mergeGapSec
    ) {
      for (const p of d.photos) absorb(last, p);
      continue;
    }
    merged.push(d);
  }
  return merged;
}

const dwellMinOf = (firstAt: number, lastAt: number): number =>
  Math.max(0, Math.round((lastAt - firstAt) / 60 + JOURNEY_THRESHOLDS.dwellTailSec / 60));

/** 交通方式：顺序判定，第一条命中就返回（train 必须排在 flight 前面） */
export function modeOf(km: number, departAt: number, arriveAt: number): string {
  const hours = Math.max(1 / 60, (arriveAt - departAt) / 3600);
  // 先排「这段根本没在走」：停留后过夜再出发，速度算出来一定是「步行」，
  // 那是假结论。按「每小时 4km 加 2 小时余量」判，超了就是说不清。
  if (hours > km / 4 + 2) return 'unknown';
  const v = km / hours;
  if (km > 800 && v > 300) return 'flight';
  if (km >= 200 && km <= 800 && v > 120) return 'train';
  if (v >= 22 && v <= 110) return 'car';
  if (v >= 6 && v < 22) return 'bike';
  if (v < 6 && km < 30) return 'walk';
  if (v > 110 && km <= 800) return 'train';
  return 'unknown';
}

/** 代表照片：先按时间分桶，桶内取分最高 —— 既有质量也有时间铺开 */
function pickFrames(photos: RawPhoto[], max: number): RawPhoto[] {
  if (photos.length === 0 || max <= 0) return [];
  const sorted = photos.slice().sort((a, b) => a.takenAt - b.takenAt || a.id.localeCompare(b.id));
  if (sorted.length <= max) return sorted;

  const anyFace = sorted.some((p) => p.hasFace);
  const scoreOf = (p: RawPhoto): number => {
    const px = Math.max(0, p.width) * Math.max(0, p.height);
    const res = Math.min(1, px / 12_000_000);
    // 有脸的照片优先：回放里放「糊脸 / 背影」是最扎眼的失败
    // 人脸分只在「这一桶里确实有人脸」时参与，否则权重归一到收藏 / 分辨率，
    // 不然没跑过 AI 的库会整体塌到同一个分数上（等于随机）。
    if (anyFace) return (p.favorite ? 0.4 : 0) + 0.35 * res + (p.hasFace ? 0.25 : 0);
    return (p.favorite ? 0.53 : 0) + 0.47 * res;
  };
  const buckets = max;
  const out: RawPhoto[] = [];
  const span = Math.max(1, sorted[sorted.length - 1].takenAt - sorted[0].takenAt);
  const best = new Array<RawPhoto | null>(buckets).fill(null);
  for (const p of sorted) {
    const idx = Math.min(buckets - 1, Math.floor(((p.takenAt - sorted[0].takenAt) / span) * buckets));
    const prev = best[idx];
    if (!prev || scoreOf(p) >= scoreOf(prev)) best[idx] = p;
  }
  for (const p of best) if (p) out.push(p);
  // 分桶可能因时间戳重复而空桶：用高分照片补齐
  if (out.length < Math.min(max, sorted.length)) {
    const rest = sorted
      .filter((p) => !out.includes(p))
      .sort((a, b) => scoreOf(b) - scoreOf(a))
      .slice(0, Math.min(max, sorted.length) - out.length);
    out.push(...rest);
  }
  return out.sort((a, b) => a.takenAt - b.takenAt || a.id.localeCompare(b.id));
}

/** 一帧 = 一张要出现在回放里的照片（站内 / 移动段） */
function frameOf(p: RawPhoto, stopId: string, legSeq: number, placeName: string, inferred: boolean): TripFrame {
  return {
    id: p.id,
    at: p.takenAt,
    path: p.path,
    latitude: p.lat == null ? undefined : r6(Number(p.lat)),
    longitude: p.lng == null ? undefined : r6(Number(p.lng)),
    stopId,
    legSeq,
    placeName,
    inferred,
    mediaKind: p.mediaKind,
    width: p.width || undefined,
    height: p.height || undefined,
  };
}

/**
 * 无 GPS 照片按时间归并到站 / 段（⑤.7）。
 *
 * 只认两种位置：落在某站停留窗口内 → 归该站（最可信）；落在两站之间 → 归那一段
 * （最多 2 张）。24h 内找不到锚点的一律丢弃 —— 宁缺毋滥，跨城硬塞会把两趟搅一起。
 */
function attachNoGps(
  noGps: RawPhoto[],
  stops: StopDraft[],
  tripStart: number,
  tripEnd: number,
): { added: number; legPhotos: Map<number, RawPhoto[]> } {
  const legPhotos = new Map<number, RawPhoto[]>();
  if (noGps.length === 0 || stops.length === 0) return { added: 0, legPhotos };
  const win = JOURNEY_THRESHOLDS.noGpsWindowSec;
  let added = 0;
  for (const p of noGps) {
    if (p.takenAt < tripStart - win || p.takenAt > tripEnd + win) continue;
    let hit = -1;
    for (let i = 0; i < stops.length; i += 1) {
      const s = stops[i];
      if (p.takenAt >= s.firstAt - 600 && p.takenAt <= s.lastAt + JOURNEY_THRESHOLDS.dwellTailSec) {
        hit = i;
        break;
      }
    }
    if (hit >= 0) {
      const s = stops[hit];
      s.photos.push(p);
      s.lastAt = Math.max(s.lastAt, p.takenAt);
      added += 1;
      continue;
    }
    let legHit = -1;
    for (let i = 0; i < stops.length - 1; i += 1) {
      if (p.takenAt > stops[i].lastAt && p.takenAt < stops[i + 1].firstAt) {
        legHit = i;
        break;
      }
    }
    if (legHit >= 0) {
      const list = legPhotos.get(legHit) ?? [];
      list.push(p);
      legPhotos.set(legHit, list);
      added += 1;
    }
  }
  return { added, legPhotos };
}

export interface BuildOptions {
  minStops: number;
  /** 开启家屏蔽且设置了家城市时传入：家城市日常照直接不进旅程 */
  homeCity?: HomeCityHint | null;
}

/** 主入口：照片 → 若干趟出行 */
export function buildTrips(photos: RawPhoto[], noGps: RawPhoto[], opts: BuildOptions): BuiltTrip[] {
  // 截屏 / 录屏跟旅程无关：有 GPS 的也不成站，无 GPS 的也不能被挂到站或移动段上
  const usable = photos.filter((p) => !p.screenshot);
  const usableNoGps = noGps.filter((p) => !p.screenshot);
  const home = opts.homeCity && opts.homeCity.city ? null : homeAnchorOf(usable);
  const groups = splitTrips(usable, home, opts.homeCity ?? null);
  const trips: BuiltTrip[] = [];
  const usedIds = new Map<string, number>();

  for (const group of groups) {
    if (group.length === 0) continue;
    const drafts = clusterStops(group);
    const startAt = group[0].takenAt;
    const endAt = group[group.length - 1].takenAt;

    // 成站门槛：够 2 张或停留够 2h；不够的照片降级成「路过照片」
    const kept: StopDraft[] = [];
    const orphans: RawPhoto[] = [];
    for (const d of drafts) {
      const dwell = d.lastAt - d.firstAt;
      if (d.photos.length >= JOURNEY_THRESHOLDS.stopMinPhotos || dwell >= JOURNEY_THRESHOLDS.stopMinDwellSec) kept.push(d);
      else orphans.push(...d.photos);
    }
    if (kept.length === 0) continue;

    const span = usableNoGps.filter((p) => p.takenAt >= startAt - JOURNEY_THRESHOLDS.noGpsWindowSec && p.takenAt <= endAt + JOURNEY_THRESHOLDS.noGpsWindowSec);
    const attached = attachNoGps(span, kept, startAt, endAt);

    // 站点 + 移动段
    const stops: TripStop[] = [];
    const legs: TripLeg[] = [];
    for (let i = 0; i < kept.length; i += 1) {
      const d = kept[i];
      const place = placeNamesOf(d.lat, d.lng, cellOf(d.photos[0], 5));
      const dwellMin = dwellMinOf(d.firstAt, d.lastAt);
      const lastOfDay =
        i === kept.length - 1 || dayIndexOf(kept[i + 1].firstAt) > dayIndexOf(d.lastAt);
      let kind = 'city';
      if (dwellMin * 60 >= JOURNEY_THRESHOLDS.lodgingSec && lastOfDay) kind = 'lodging';
      else if (d.photos.length >= 10 && dwellMin >= 90) kind = 'scenic';
      else if (d.photos.length <= 2 && dwellMin < 60) kind = 'transit';
      const frames = pickFrames(d.photos, JOURNEY_THRESHOLDS.framesPerStop);
      stops.push({
        id: `${i + 1}`,
        seq: i + 1,
        name: stopLabelOf(place),
        place: stopLabelOf(place),
        latitude: r6(d.lat),
        longitude: r6(d.lng),
        arriveAt: d.firstAt,
        leaveAt: d.lastAt,
        dwellMin,
        photoCount: d.photos.length,
        kind,
        inferred: d.photos.some((p) => p.lat == null),
        coverPath: frames[0]?.path ?? '',
        photos: d.photos,
      });

      if (i > 0) {
        const prev = kept[i - 1];
        const km = haversineKm(prev.lat, prev.lng, d.lat, d.lng);
        const between = orphans
          .filter((p) => p.takenAt > prev.lastAt && p.takenAt < d.firstAt)
          .concat(attached.legPhotos.get(i - 1) ?? [])
          .sort((a, b) => a.takenAt - b.takenAt || a.id.localeCompare(b.id));
        const legPhotos = pickFrames(between, JOURNEY_THRESHOLDS.framesPerLeg);
        legs.push({
          seq: i,
          fromStopId: `${i}`,
          toStopId: `${i + 1}`,
          departAt: prev.lastAt,
          arriveAt: d.firstAt,
          km: Math.round(km * 10) / 10,
          mode: modeOf(km, prev.lastAt, d.firstAt),
          path: [
            { latitude: r6(prev.lat), longitude: r6(prev.lng) },
            { latitude: r6(d.lat), longitude: r6(d.lng) },
          ],
          photoCount: between.length,
          photos: legPhotos,
        });
      }
    }

    // 帧：站点在前、段落在后，统一按时间排
    const frames: TripFrame[] = [];
    for (const s of stops) {
      for (const p of pickFrames(s.photos, JOURNEY_THRESHOLDS.framesPerStop)) {
        frames.push(frameOf(p, s.id, 0, s.place, p.lat == null));
      }
    }
    for (const l of legs) {
      for (const p of l.photos) frames.push(frameOf(p, '', l.seq, '', p.lat == null));
    }
    frames.sort((a, b) => a.at - b.at || a.id.localeCompare(b.id));

    // 起终点：起点 = 第一站；终点 = 离起点最远的那一站（不是最后一站）
    const originStop = stops[0];
    let destStop = stops[0];
    let maxKm = -1;
    for (const s of stops) {
      const km = haversineKm(originStop.latitude, originStop.longitude, s.latitude, s.longitude);
      if (km > maxKm) {
        maxKm = km;
        destStop = s;
      }
    }
    const originNames = placeNamesOf(originStop.latitude, originStop.longitude);
    const destNames = placeNamesOf(destStop.latitude, destStop.longitude);
    const totalKm = legs.reduce((sum, l) => sum + l.km, 0);
    const tz = tzOffsetOfLng(Number(group[0].lng));
    const days = dayIndexAt(endAt, tz) - dayIndexAt(startAt, tz) + 1;
    const oneDay = days <= 1 && endAt - startAt < 20 * HOUR;
    const sameCity = !!originNames.city && !!destNames.city && originNames.city === destNames.city;
    const crossCity = !sameCity || totalKm >= 80;
    const chain: string[] = [];
    for (const s of stops) {
      const label = s.name || s.place;
      if (label && !chain.includes(label)) chain.push(label);
      if (chain.length >= 4) break;
    }
    // 主力交通方式按「公里数」加权，不按段数：一段飞机 1200km 比两段 3km 的步行更能代表这趟
    const modeKm = new Map<string, number>();
    for (const l of legs) {
      if (l.mode === 'unknown') continue;
      modeKm.set(l.mode, (modeKm.get(l.mode) ?? 0) + l.km);
    }
    let mode = 'unknown';
    let modeBest = 0;
    for (const [m, km] of modeKm) {
      if (km > modeBest) {
        modeBest = km;
        mode = m;
      }
    }

    const idBase = `${ymdOf(startAt)}_${cellOf(group[0], 5) || 'nogeo'}_${ymdOf(endAt)}`;
    const seen = (usedIds.get(idBase) ?? 0) + 1;
    usedIds.set(idBase, seen);
    const id = seen === 1 ? idBase : `${idBase}_${seen}`;

    const title = tripTitleOf(
      { origin: originNames, destination: destNames, km: totalKm, days, stops: stops.length, oneDay, sameCity },
      startAt,
    );
    // 库集合只从「站里的照片」取：帧是抽稀过的，会漏掉没被抽中的库
    const libSet = new Set<string>();
    for (const s of stops) {
      for (const p of s.photos) {
        if (p.libraryId) libSet.add(p.libraryId);
      }
    }
    trips.push({
      id,
      title,
      startAt,
      endAt,
      days,
      nights: Math.max(0, days - 1),
      km: Math.round(totalKm * 10) / 10,
      photoCount: group.length + attached.added,
      stopCount: stops.length,
      origin: { ...originNames, latitude: originStop.latitude, longitude: originStop.longitude },
      destination: { ...destNames, latitude: destStop.latitude, longitude: destStop.longitude },
      placeChain: chain,
      coverPath: frames[0]?.path ?? '',
      mode,
      inferredCount: attached.added,
      crossCity,
      oneDay,
      folded: stops.length < opts.minStops,
      stops,
      legs,
      frames,
      libraryIds: [...libSet].sort(),
    });
  }

  return trips.sort((a, b) => b.startAt - a.startAt);
}

const ymdOf = (sec: number): string => {
  const d = new Date(sec * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${d.getFullYear()}${p(d.getMonth() + 1)}${p(d.getDate())}`;
};

/** 只要「站的核心字段」，读表 / 合并 / 拆分都能直接喂进来（表里没有 photos） */
export interface StopLike {
  id: string;
  seq: number;
  name: string;
  place: string;
  latitude: number;
  longitude: number;
  arriveAt: number;
  leaveAt: number;
  photoCount: number;
  kind?: string;
}

/**
 * 用「站 + 帧」重算一趟的汇总（合并 / 拆分 / 读表都走这一份公式）。
 *
 * legs 不落库：移动段本来就是相邻站的两端点连线（③ 明确不做轨迹还原），
 * 由站现推比存一份再对不上更安全。代价是 leg 的 `photoCount` 归 0 ——
 * 客户端不展示它，接口字段保留是为了契约稳定。
 */
export function summarizeTrip(input: {
  stops: StopLike[];
  frames: TripFrame[];
  photoCount?: number;
  inferredCount?: number;
  titleOverride?: string;
  /** 合并 / 拆分时由调用方给出：站上没有照片，只能把源趟的库集合并进来 */
  libraryIds?: string[];
}): BuiltTrip {
  const { stops, frames } = input;
  const legs: TripLeg[] = [];
  for (let i = 1; i < stops.length; i += 1) {
    const prev = stops[i - 1];
    const cur = stops[i];
    const km = haversineKm(prev.latitude, prev.longitude, cur.latitude, cur.longitude);
    legs.push({
      seq: i,
      fromStopId: prev.id,
      toStopId: cur.id,
      departAt: prev.leaveAt,
      arriveAt: cur.arriveAt,
      km: Math.round(km * 10) / 10,
      mode: modeOf(km, prev.leaveAt, cur.arriveAt),
      path: [
        { latitude: r6(prev.latitude), longitude: r6(prev.longitude) },
        { latitude: r6(cur.latitude), longitude: r6(cur.longitude) },
      ],
      photoCount: 0,
      photos: [],
    });
  }

  const first = stops[0];
  const startAt = Math.min(...stops.map((s) => s.arriveAt));
  const endAt = Math.max(...stops.map((s) => s.leaveAt));
  const totalKm = legs.reduce((sum, l) => sum + l.km, 0);
  const tz = tzOffsetOfLng(Number(first.longitude));
  const days = Math.max(1, dayIndexAt(endAt, tz) - dayIndexAt(startAt, tz) + 1);
  const oneDay = days <= 1 && endAt - startAt < 20 * HOUR;

  let destStop = first;
  let maxKm = -1;
  for (const s of stops) {
    const km = haversineKm(first.latitude, first.longitude, s.latitude, s.longitude);
    if (km > maxKm) {
      maxKm = km;
      destStop = s;
    }
  }
  const originNames = placeNamesOf(first.latitude, first.longitude);
  const destNames = placeNamesOf(destStop.latitude, destStop.longitude);
  const sameCity = !!originNames.city && !!destNames.city && originNames.city === destNames.city;
  const crossCity = !sameCity || totalKm >= 80;

  const chain: string[] = [];
  for (const s of stops) {
    const label = s.name || s.place;
    if (label && !chain.includes(label)) chain.push(label);
    if (chain.length >= 4) break;
  }

  const modeKm = new Map<string, number>();
  for (const l of legs) {
    if (l.mode === 'unknown') continue;
    modeKm.set(l.mode, (modeKm.get(l.mode) ?? 0) + l.km);
  }
  let mode = 'unknown';
  let modeBest = 0;
  for (const [m, km] of modeKm) {
    if (km > modeBest) {
      modeBest = km;
      mode = m;
    }
  }

  const titleAuto = tripTitleOf(
    { origin: originNames, destination: destNames, km: totalKm, days, stops: stops.length, oneDay, sameCity },
    startAt,
  );
  const titleOverride = (input.titleOverride || '').trim();

  return {
    id: '',
    title: titleOverride || titleAuto,
    startAt,
    endAt,
    days,
    nights: Math.max(0, days - 1),
    km: Math.round(totalKm * 10) / 10,
    photoCount: input.photoCount ?? stops.reduce((n, s) => n + (s.photoCount || 0), 0),
    stopCount: stops.length,
    origin: { ...originNames, latitude: r6(first.latitude), longitude: r6(first.longitude) },
    destination: { ...destNames, latitude: r6(destStop.latitude), longitude: r6(destStop.longitude) },
    placeChain: chain,
    coverPath: frames[0]?.path ?? '',
    mode,
    inferredCount: input.inferredCount ?? 0,
    crossCity,
    oneDay,
    folded: false,
    stops: stops.map((s) => ({
      id: s.id,
      seq: s.seq,
      name: s.name,
      place: s.place,
      latitude: s.latitude,
      longitude: s.longitude,
      arriveAt: s.arriveAt,
      leaveAt: s.leaveAt,
      dwellMin: Math.max(0, Math.round((s.leaveAt - s.arriveAt) / 60)),
      photoCount: s.photoCount,
      kind: s.kind || 'city',
      inferred: false,
      coverPath: frames.find((f) => f.stopId === s.id)?.path ?? '',
      photos: [],
    })),
    legs,
    frames,
    libraryIds: input.libraryIds ?? [],
  };
}

