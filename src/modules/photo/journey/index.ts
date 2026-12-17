import type { FastifyInstance } from 'fastify';
import { secured } from '../../../../kernel/route';
import { Err } from '../../../../kernel/errors';
import type { KernelApi } from '../../../../kernel/types';
import { TAG } from '../util';
import { type BuiltTrip } from './cluster';
import { encode } from '../geo/geohash';
import { PHOTO_JOURNEY_SCHEMAS } from './schemas';
import { kickJourneyThumbPrewarm } from '../../files/thumb-prewarm';
import {
  addMergeOp,
  addSplitOp,
  addUnmergeOp,
  allStopsOfOwner,
  buildLive,
  clearJourneyDerived,
  clearTripTitle,
  ensureBuilt,
  framesOf,
  frameToJson,
  getHome,
  getTripRow,
  isLibraryVisible,
  legsOfStops,
  listOps,
  listTripRows,
  logJourneyOp,
  renameStop,
  setHome,
  setTripHidden,
  setTripTitle,
  stateOf,
  stopToJson,
  stopsOf,
  summaryOfRow,
  type FrameRow,
  type HomeSetting,
  type StopRow,
  type TripOpRow,
  type TripRow,
} from './store';
import { listChinaRegions, locateInChina } from '../geo/china';

/**
 * 旅程回放（P1）：读表 + 用户纠正。
 *
 * 与 P0 的差别只有一条：不再每次请求现算。`ensureBuilt` 用两层指纹决定要不要重算
 * （`count:max(taken_at)` 决定算不算，`fingerprint` 决定写哪几趟），用户操作以配方形式
 * 重放，所以新照片进来不会把改名 / 合并 / 拆分洗掉。
 *
 * 写失败不阻塞读：`ensureBuilt` 失败时这里退回 P0 的现算路径，页面最多慢一点，不会空屏。
 *
 * 路由：
 *   GET  /photo/journey/trips                     列表
 *   GET  /photo/journey/trips/:id                 一趟骨架（老 id 走 alias）
 *   GET  /photo/journey/trips/:id/frames          帧（游标分页）
 *   POST /photo/journey/trips/:id/rename          改标题
 *   POST /photo/journey/trips/:id/hide            隐藏 / 取消隐藏
 *   POST /photo/journey/trips/merge               合并多趟
 *   POST /photo/journey/trips/:id/split           按时刻拆开
 *   POST /photo/journey/trips/:id/stops/:stopId/rename  给站改名（并记住这一格）
 *   GET  /photo/journey/state                     落库状态（客户端用来提示「正在重建」）
 */

const ref = (id: string) => ({ $ref: `${id}#` });

const nowSec = () => Math.floor(Date.now() / 1000);

const encodeCursor = (offset: number) => Buffer.from(`o${offset}`).toString('base64url');
const decodeCursor = (cursor?: string): number | null => {
  if (!cursor) return 0;
  try {
    const text = Buffer.from(cursor, 'base64url').toString('utf8');
    if (!text.startsWith('o')) return null;
    const n = Number(text.slice(1));
    return Number.isFinite(n) && n >= 0 ? n : null;
  } catch {
    return null;
  }
};

const encodeFrameCursor = (at: number, id: string) => Buffer.from(`${at}|${id}`).toString('base64url');
const decodeFrameCursor = (cursor?: string): { at: number; id: string } | null => {
  if (!cursor) return { at: 0, id: '' };
  try {
    const text = Buffer.from(cursor, 'base64url').toString('utf8');
    const [at, id] = text.split('|');
    const n = Number(at);
    if (!Number.isFinite(n) || !id) return null;
    return { at: n, id };
  } catch {
    return null;
  }
};

interface StopJson {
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
}

interface LegJson {
  seq: number;
  fromStopId: string;
  toStopId: string;
  departAt: number;
  arriveAt: number;
  km: number;
  mode: string;
  path: Array<{ latitude: number; longitude: number }>;
  photoCount: number;
}

interface SummaryJson {
  id: string;
  title: string;
  startAt: number;
  endAt: number;
  days: number;
  nights: number;
  km: number;
  photoCount: number;
  stopCount: number;
  origin: unknown;
  destination: unknown;
  placeChain: string[];
  coverPath: string;
  mode: string;
  inferredCount: number;
  crossCity: boolean;
  oneDay: boolean;
  folded: boolean;
  hidden: boolean;
  libraryIds: string[];
}

interface PlaceLike {
  city?: string;
  province?: string;
}
interface GeoPointLike {
  latitude?: number;
  longitude?: number;
}

const geoCache = new Map<string, { province: string; city: string } | null>();

function locatePoint(lat: number, lng: number): { province: string; city: string } | null {
  if (!Number.isFinite(lat) || !Number.isFinite(lng)) return null;
  const key = `${lat.toFixed(4)},${lng.toFixed(4)}`;
  const hit = geoCache.get(key);
  if (hit !== undefined) return hit;
  const loc = locateInChina(lat, lng);
  const out = loc ? { province: loc.province, city: loc.city || loc.province } : null;
  if (geoCache.size > 8000) geoCache.clear();
  geoCache.set(key, out);
  return out;
}

/** 一个坐标点是不是在家城市（省名也有时要求一致） */
function isHomePoint(lat: number, lng: number, home: HomeSetting): boolean {
  if (!home.city) return false;
  const loc = locatePoint(Number(lat), Number(lng));
  if (!loc) return false;
  if (loc.city !== home.city) return false;
  if (home.province && loc.province && loc.province !== home.province) return false;
  return true;
}

/**
 * 「家所在城市的本地旅程」：**所有停靠点都在家城市**才算。
 * 只要有一站在家城市之外（哪怕起点/终点有一个在家）就算出门旅行，留着；
 * 没有站点信息时退回旧的起终点都在家城市的判定。
 */
function isHomeTrip(sum: { origin?: unknown; destination?: unknown }, home: HomeSetting, stops?: GeoPointLike[]): boolean {
  if (!home.city) return false;
  if (stops && stops.length > 0) {
    let checked = 0;
    for (const s of stops) {
      if (!Number.isFinite(s.latitude) || !Number.isFinite(s.longitude)) continue;
      checked += 1;
      if (!isHomePoint(Number(s.latitude), Number(s.longitude), home)) return false;
    }
    if (checked > 0) return true;
  }
  const o = (sum.origin || {}) as PlaceLike;
  const d = (sum.destination || {}) as PlaceLike;
  if (o.city !== home.city || d.city !== home.city) return false;
  if (home.province && o.province && d.province) {
    return o.province === home.province && d.province === home.province;
  }
  return true;
}

/** 开启家屏蔽时，把一趟/一帧里落在「家城市」的点挑出来（详情与帧接口据此剔除） */
function frameIsHome(
  frame: { latitude?: number | null; longitude?: number | null; stopId?: string },
  stopPointById: Map<string, GeoPointLike>,
  home: HomeSetting,
): boolean {
  if (frame.latitude != null && frame.longitude != null) {
    return isHomePoint(Number(frame.latitude), Number(frame.longitude), home);
  }
  const stop = frame.stopId ? stopPointById.get(String(frame.stopId)) : null;
  if (stop && Number.isFinite(stop.latitude) && Number.isFinite(stop.longitude)) {
    return isHomePoint(Number(stop.latitude), Number(stop.longitude), home);
  }
  return false;
}

/** 表里的结果能不能用：刚重算成功，或上次成功过且没记错误 */
async function tableReady(k: KernelApi, uid: string): Promise<boolean> {
  const rebuilt = await ensureBuilt(k, { uid });
  if (rebuilt) return true;
  const st = await stateOf(k, uid);
  return st.built && !st.lastError;
}

function summaryOfBuilt(t: BuiltTrip, minStops: number): SummaryJson {
  return {
    id: t.id,
    title: t.title,
    startAt: t.startAt,
    endAt: t.endAt,
    days: t.days,
    nights: t.nights,
    km: t.km,
    photoCount: t.photoCount,
    stopCount: t.stopCount,
    origin: t.origin,
    destination: t.destination,
    placeChain: t.placeChain,
    coverPath: t.coverPath,
    mode: t.mode,
    inferredCount: t.inferredCount,
    crossCity: t.crossCity,
    oneDay: t.oneDay,
    folded: t.stopCount < minStops,
    hidden: false,
    libraryIds: t.libraryIds,
  };
}

function stopsOfBuilt(t: BuiltTrip): StopJson[] {
  return t.stops.map(({ photos, ...rest }) => {
    void photos;
    return rest;
  });
}

function legsOfBuilt(t: BuiltTrip): LegJson[] {
  return t.legs.map(({ photos, ...rest }) => {
    void photos;
    return rest;
  });
}

const framesOfBuilt = (t: BuiltTrip) => t.frames;

function stopRowsToJson(rows: StopRow[]): StopJson[] {
  return rows.map(stopToJson);
}

function frameRowsToJson(rows: FrameRow[]) {
  return rows.map(frameToJson);
}

/** 同一时间窗内最贴近的一趟：先比覆盖度，同覆盖度取跨度更大的（合并结果优先于其中某一段） */
function pickByRange(rows: TripRow[], start: number, end: number): TripRow | null {
  const span = Math.max(1, end - start);
  let best: TripRow | null = null;
  let bestScore = 0;
  let bestSpan = -1;
  for (const row of rows) {
    const overlap = Math.min(Number(row.end_at), end) - Math.max(Number(row.start_at), start);
    if (overlap <= 0) continue;
    const score = overlap / span;
    const rowSpan = Number(row.end_at) - Number(row.start_at);
    if (score > bestScore + 1e-9 || (Math.abs(score - bestScore) <= 1e-9 && rowSpan > bestSpan)) {
      best = row;
      bestScore = score;
      bestSpan = rowSpan;
    }
  }
  return best;
}

export async function registerPhotoJourney(app: FastifyInstance, k: KernelApi): Promise<void> {
  for (const schema of PHOTO_JOURNEY_SCHEMAS) app.addSchema(schema);
  kickJourneyThumbPrewarm(k);

  app.get(
    '/api/v1/photo/journey/trips',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyTrips',
        tags: TAG,
        summary: '旅程回放：出行列表（落库结果 + 用户纠正已生效）',
        querystring: ref('PhotoJourneyTripsQuery'),
        response: { 200: ref('PhotoJourneyTripList'), 400: ref('PhotoJourneyError') },
      },
    }),
    async (req: any, reply: any) => {
      const q = (req.query || {}) as Record<string, unknown>;
      const from = q.from == null ? null : Number(q.from);
      const to = q.to == null ? null : Number(q.to);
      if ((from != null && !Number.isFinite(from)) || (to != null && !Number.isFinite(to))) {
        return reply.code(400).send({ error: Err.badRequest, message: 'invalid from/to' });
      }
      if (from != null && to != null && from > to) {
        return reply.code(400).send({ error: Err.badRequest, message: 'from > to' });
      }
      const minStops = Math.max(1, Math.min(Number(q.minStops) || 2, 50));
      const crossCityOnly = q.crossCity === true || q.crossCity === 'true' || q.crossCity === '1';
      const includeHidden = q.includeHidden === true || q.includeHidden === 'true' || q.includeHidden === '1';
      const sort = String(q.sort || 'time');
      const limit = Math.max(1, Math.min(Number(q.limit) || 20, 100));
      const libraryId = typeof q.libraryId === 'string' ? q.libraryId.trim() : '';
      const offset = decodeCursor(typeof q.cursor === 'string' ? q.cursor : undefined);
      if (offset == null) {
        return reply.code(400).send({ error: Err.badRequest, message: 'invalid cursor' });
      }

      const uid = String(req.user?.sub || '');
      // 隐私边界：库里看不见的 id 一律当「这里没有内容」，不回 403/404，
      // 免得别人能拿它当探测「这个库存不存在 / 是不是你的」的探针
      if (libraryId && !(await isLibraryVisible(k, uid, libraryId))) {
        return { items: [], total: 0, folded: 0, hiddenByHome: 0, nextCursor: undefined, generatedAt: nowSec() };
      }
      const home = await getHome(k, uid);
      const activeHome = home && home.block && home.city ? home : null;
      const ready = await tableReady(k, uid);

      let items: SummaryJson[];
      let foldedCount: number;
      // 家屏蔽按「所有停靠点是否都在家城市」判定，需要停靠点坐标（有屏蔽时才查）
      const allStops: Record<string, Array<{ latitude: number; longitude: number }>> = {};
      if (ready) {
        if (activeHome) {
          const map = await allStopsOfOwner(k, uid);
          for (const [tripId, list] of Object.entries(map)) {
            allStops[tripId] = list.map((s) => ({ latitude: Number(s.latitude), longitude: Number(s.longitude) }));
          }
        }
        const rows = await listTripRows(k, { uid, from, to, includeHidden, libraryId });
        const all = rows.map((row) => ({ row, sum: summaryOfRow(row, minStops) }));
        foldedCount = all.filter((x) => x.sum.folded).length;
        let picked = all.filter((x) => !x.sum.folded);
        if (crossCityOnly) picked = picked.filter((x) => x.sum.crossCity);
        if (sort === 'km') picked.sort((a, b) => b.sum.km - a.sum.km);
        else if (sort === 'photos') picked.sort((a, b) => b.sum.photoCount - a.sum.photoCount);
        else picked.sort((a, b) => b.sum.startAt - a.sum.startAt);
        items = picked.map((x) => x.sum as SummaryJson);
      } else {
        const trips = await buildLive(k, { uid, libraryId: libraryId || undefined });
        if (activeHome) {
          for (const t of trips) {
            allStops[t.id] = t.stops.map((s) => ({ latitude: Number(s.latitude), longitude: Number(s.longitude) }));
          }
        }
        foldedCount = trips.filter((t) => t.stopCount < minStops).length;
        let picked = trips.filter((t) => t.stopCount >= minStops);
        // 现算路径也按库收一次：单库读的时候 loadPhotos 已经筛过了，这里兜住跨库的趟
        if (libraryId) picked = picked.filter((t) => t.libraryIds.includes(libraryId));
        if (crossCityOnly) picked = picked.filter((t) => t.crossCity);
        if (sort === 'km') picked = picked.slice().sort((a, b) => b.km - a.km);
        else if (sort === 'photos') picked = picked.slice().sort((a, b) => b.photoCount - a.photoCount);
        else picked = picked.slice().sort((a, b) => b.startAt - a.startAt);
        items = picked.map((t) => summaryOfBuilt(t, minStops));
      }

      let hiddenByHome = 0;
      if (activeHome) {
        const kept: SummaryJson[] = [];
        for (const it of items) {
          if (isHomeTrip(it, activeHome, allStops[it.id])) hiddenByHome += 1;
          else kept.push(it);
        }
        items = kept;
      }
      const page = items.slice(offset, offset + limit);
      const next = offset + page.length < items.length ? encodeCursor(offset + page.length) : undefined;
      return { items: page, total: items.length, folded: foldedCount, hiddenByHome, nextCursor: next, generatedAt: nowSec() };
    },
  );

  app.get(
    '/api/v1/photo/journey/trips/:id',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyTrip',
        tags: TAG,
        summary: '旅程回放：一趟的骨架（停靠点 + 移动段，不含照片；老 id 自动跳到新 id）',
        response: {
          200: ref('PhotoJourneyTripDetail'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const home = await getHome(k, uid);
      const activeHome = home && home.block && home.city ? home : null;
      const ready = await tableReady(k, uid);

      if (ready) {
        const row = await getTripRow(k, uid, id);
        if (!row) {
          return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
        }
        const rawStops = await stopsOf(k, String(row.id));
        let frames = await framesOf(k, String(row.id));
        let stopRows = rawStops;
        if (activeHome) {
          // 开启家屏蔽：出门旅程里属于家城市的站与照片不再展示，只保留离开家之后的部分
          const stopPointById = new Map<string, GeoPointLike>(
            rawStops.map((s) => [String(s.id), { latitude: Number(s.latitude), longitude: Number(s.longitude) }]),
          );
          stopRows = rawStops.filter((s) => !isHomePoint(Number(s.latitude), Number(s.longitude), activeHome));
          frames = frames.filter(
            (f) =>
              !frameIsHome(
                { latitude: f.latitude, longitude: f.longitude, stopId: String(f.stop_id || '') },
                stopPointById,
                activeHome,
              ),
          );
        }
        const legs = legsOfStops(stopRows);
        return {
          trip: summaryOfRow(row, 1),
          stops: stopRowsToJson(stopRows),
          legs,
          frameCount: frames.length,
        };
      }

      const trips = await buildLive(k, { uid });
      const hit = trips.find((t) => t.id === id) ?? null;
      if (!hit) {
        return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      }
      let stopsOut = stopsOfBuilt(hit);
      let legsOut = legsOfBuilt(hit);
      let framesOut = framesOfBuilt(hit);
      if (activeHome) {
        const stopPointById = new Map<string, GeoPointLike>(
          hit.stops.map((s) => [String(s.id), { latitude: s.latitude, longitude: s.longitude }]),
        );
        const keptStops = hit.stops.filter((s) => !isHomePoint(s.latitude, s.longitude, activeHome));
        stopsOut = stopsOfBuilt({ ...hit, stops: keptStops } as BuiltTrip);
        framesOut = framesOut.filter(
          (f) => !frameIsHome({ latitude: f.latitude, longitude: f.longitude, stopId: String(f.stopId || '') }, stopPointById, activeHome),
        );
        const keptIds = new Set(keptStops.map((s) => s.id));
        legsOut = legsOfBuilt(hit).filter((l) => keptIds.has(l.fromStopId) && keptIds.has(l.toStopId));
      }
      return {
        trip: summaryOfBuilt(hit, 1),
        stops: stopsOut,
        legs: legsOut,
        frameCount: framesOut.length,
      };
    },
  );

  app.get(
    '/api/v1/photo/journey/trips/:id/frames',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyFrames',
        tags: TAG,
        summary: '旅程回放：帧（按时间排，游标分页）',
        querystring: ref('PhotoJourneyFramesQuery'),
        response: {
          200: ref('PhotoJourneyFrameList'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const q = (req.query || {}) as Record<string, unknown>;
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const cur = decodeFrameCursor(typeof q.cursor === 'string' ? q.cursor : undefined);
      if (cur == null) {
        return reply.code(400).send({ error: Err.badRequest, message: 'invalid cursor' });
      }
      const stopId = typeof q.stopId === 'string' ? q.stopId : '';
      const limit = Math.max(1, Math.min(Number(q.limit) || 60, 200));
      const home = await getHome(k, uid);
      const activeHome = home && home.block && home.city ? home : null;
      const ready = await tableReady(k, uid);

      let frames: Array<Record<string, unknown> & { at: number; id: string; stopId: string }>;
      if (ready) {
        const row = await getTripRow(k, uid, id);
        if (!row) {
          return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
        }
        let rows = await framesOf(k, String(row.id));
        if (activeHome) {
          const stopPointById = new Map<string, GeoPointLike>(
            (await stopsOf(k, String(row.id))).map((s) => [
              String(s.id),
              { latitude: Number(s.latitude), longitude: Number(s.longitude) },
            ]),
          );
          rows = rows.filter(
            (f) =>
              !frameIsHome(
                { latitude: f.latitude, longitude: f.longitude, stopId: String(f.stop_id || '') },
                stopPointById,
                activeHome,
              ),
          );
        }
        frames = frameRowsToJson(rows) as any;
      } else {
        const trips = await buildLive(k, { uid });
        const hit = trips.find((t) => t.id === id);
        if (!hit) {
          return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
        }
        let list = framesOfBuilt(hit);
        if (activeHome) {
          const stopPointById = new Map<string, GeoPointLike>(
            hit.stops.map((s) => [String(s.id), { latitude: s.latitude, longitude: s.longitude }]),
          );
          list = list.filter(
            (f) => !frameIsHome({ latitude: f.latitude, longitude: f.longitude, stopId: String(f.stopId || '') }, stopPointById, activeHome),
          );
        }
        frames = list as any;
      }

      if (stopId) frames = frames.filter((f) => f.stopId === stopId);
      const start =
        cur.at === 0 && cur.id === ''
          ? 0
          : frames.findIndex((f) => f.at > cur.at || (f.at === cur.at && f.id > cur.id));
      const from = start < 0 ? frames.length : start;
      const page = frames.slice(from, from + limit);
      const last = page[page.length - 1];
      return {
        items: page,
        total: frames.length,
        nextCursor: from + page.length < frames.length && last ? encodeFrameCursor(last.at, last.id) : undefined,
      };
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/:id/rename',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyRename',
        tags: TAG,
        summary: '旅程回放：给一趟改名（只写 title_override，永不参与重算）',
        body: ref('PhotoJourneyRenameBody'),
        response: {
          200: ref('PhotoJourneyTripOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const title = String((req.body || {}).title || '').trim();
      if (!title) return reply.code(400).send({ error: Err.badRequest, message: 'empty title' });
      await tableReady(k, uid);
      const ok = await setTripTitle(k, uid, id, title);
      if (!ok) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      const row = await getTripRow(k, uid, id);
      if (!row) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      await logJourneyOp(k, uid, 'journey_rename', [String(row.id)], { title });
      return { ok: true, trip: summaryOfRow(row, 1) };
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/:id/hide',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyHide',
        tags: TAG,
        summary: '旅程回放：隐藏 / 取消隐藏一趟（隐藏后列表默认不带，重算不覆盖）',
        body: ref('PhotoJourneyHideBody'),
        response: {
          200: ref('PhotoJourneyTripOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const hidden = (req.body || {}).hidden === true;
      await tableReady(k, uid);
      const ok = await setTripHidden(k, uid, id, hidden);
      if (!ok) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      const row = await getTripRow(k, uid, id);
      if (!row) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      await logJourneyOp(k, uid, hidden ? 'journey_hide' : 'journey_unhide', [String(row.id)], { hidden });
      return { ok: true, trip: summaryOfRow(row, 1) };
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/merge',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyMerge',
        tags: TAG,
        summary: '旅程回放：把相邻几趟并成一趟（存配方，重算后仍生效；老 id 留 alias）',
        body: ref('PhotoJourneyMergeBody'),
        response: {
          200: ref('PhotoJourneyTripOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const body = (req.body || {}) as { tripIds?: unknown; title?: unknown; force?: unknown };
      const ids = Array.isArray(body.tripIds) ? body.tripIds.map((v) => String(v)).filter(Boolean) : [];
      if (ids.length < 2) return reply.code(400).send({ error: Err.badRequest, message: 'need >= 2 trips' });
      const force = body.force === true;
      await tableReady(k, uid);

      const rows: TripRow[] = [];
      for (const id of ids) {
        const row = await getTripRow(k, uid, id);
        if (!row) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
        if (!rows.some((r) => String(r.id) === String(row.id))) rows.push(row);
      }
      if (rows.length < 2) return reply.code(400).send({ error: Err.badRequest, message: 'need >= 2 distinct trips' });
      rows.sort((a, b) => Number(a.start_at) - Number(b.start_at));

      if (!force) {
        for (let i = 1; i < rows.length; i += 1) {
          const prev = rows[i - 1];
          const cur = rows[i];
          const gap = Number(cur.start_at) - Number(prev.end_at);
          if (gap <= 36 * 3600) continue;
          // 间隔太久的：只有「上一趟收尾的站和下一趟开头的站几乎同一点」才允许
          const prevStops = await stopsOf(k, String(prev.id));
          const curStops = await stopsOf(k, String(cur.id));
          const tail = prevStops[prevStops.length - 1];
          const head = curStops[0];
          const sameCell =
            tail && head && encode(Number(tail.latitude), Number(tail.longitude), 5) === encode(Number(head.latitude), Number(head.longitude), 5);
          if (!sameCell) {
            return reply
              .code(400)
              .send({ error: Err.badRequest, message: 'trips too far apart (use force)', code: 'merge-not-adjacent' });
          }
        }
      }

      const ranges = rows.map((r) => [Number(r.start_at), Number(r.end_at)] as [number, number]);
      // 记下每个成员的摘要：之后「打散」撤销合并时，拆回来的各趟仍能拿回各自的照片数 / 库集
      const members = rows.map((r) => {
        let libraryIds: string[] = [];
        try {
          const parsed = JSON.parse(String(r.library_ids_json || '[]')) as unknown;
          if (Array.isArray(parsed)) libraryIds = parsed.map((x) => String(x));
        } catch {
          libraryIds = [];
        }
        return {
          start: Number(r.start_at),
          end: Number(r.end_at),
          photoCount: Number(r.photo_count || 0),
          inferredCount: Number(r.inferred_count || 0),
          libraryIds,
        };
      });
      await addMergeOp(k, uid, ranges, typeof body.title === 'string' ? body.title : undefined, members);
      await ensureBuilt(k, { uid });

      const start = Math.min(...ranges.map((r) => r[0]));
      const end = Math.max(...ranges.map((r) => r[1]));
      const after = await listTripRows(k, { uid, includeHidden: true });
      const merged = pickByRange(after, start, end);
      if (!merged) {
        return reply.code(400).send({ error: Err.badRequest, message: 'merge produced nothing', code: 'merge-failed' });
      }
      // 合并时给的标题当作用户命名写进 override（重算永远不覆盖它）；不传就保留成员原有的
      const title = typeof body.title === 'string' ? body.title.trim() : '';
      if (title) await setTripTitle(k, uid, String(merged.id), title);
      const finalRow = (await getTripRow(k, uid, String(merged.id))) || merged;
      await logJourneyOp(k, uid, 'journey_merge', ids, { into: String(merged.id), start, end });
      return { ok: true, trip: summaryOfRow(finalRow, 1) };
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/:id/split',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneySplit',
        tags: TAG,
        summary: '旅程回放：在指定时刻把一趟拆成两趟（两侧各留原 id 与 `<key>_s`）',
        body: ref('PhotoJourneySplitBody'),
        response: {
          200: ref('PhotoJourneySplitOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const at = Number((req.body || {}).at);
      if (!Number.isFinite(at)) return reply.code(400).send({ error: Err.badRequest, message: 'invalid at' });
      await tableReady(k, uid);

      const row = await getTripRow(k, uid, id);
      if (!row) return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });

      const start = Number(row.start_at);
      const end = Number(row.end_at);
      if (at <= start + 600 || at >= end - 600) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split point at edge', code: 'split-at-edge' });
      }
      const stopRows = await stopsOf(k, String(row.id));
      const leftCount = stopRows.filter((s) => Number(s.arrive_at) < at).length;
      if (leftCount === 0 || leftCount === stopRows.length) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split point between stops', code: 'split-no-anchor' });
      }

      await addSplitOp(k, uid, [start, end], at, String(row.id));
      await ensureBuilt(k, { uid });

      // 拆分产物的 id 是确定的：左半段仍是原 id，右半段是 `原 id_<at 的 base36>`
      const left = await getTripRow(k, uid, String(row.id));
      const right = await getTripRow(k, uid, `${String(row.id)}_${at.toString(36)}`);
      if (!left || !right || String(left.id) === String(right.id) || Number(left.start_at) > Number(right.start_at)) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split produced nothing', code: 'split-failed' });
      }
      await logJourneyOp(k, uid, 'journey_split', [String(row.id)], { at, left: String(left.id), right: String(right.id) });
      return { ok: true, trips: [left, right].map((r) => summaryOfRow(r, 1)) };
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/:id/stops/:stopId/rename',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyRenameStop',
        tags: TAG,
        summary: '旅程回放：给站改名（并记住这一格 geohash5，下次重建自动复用）',
        body: ref('PhotoJourneyStopRenameBody'),
        response: {
          200: ref('PhotoJourneyStopOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      const stopId = String((req.params || {}).stopId || '');
      const name = String((req.body || {}).name || '').trim();
      if (!name) return reply.code(400).send({ error: Err.badRequest, message: 'empty name' });
      await tableReady(k, uid);
      const row = await renameStop(k, uid, id, stopId, name);
      if (!row) {
        return reply.code(404).send({ error: Err.notFound, message: 'stop not found', code: 'stop-not-found' });
      }
      await logJourneyOp(k, uid, 'journey_rename_stop', [stopId], { name, tripId: id });
      return { ok: true, stop: stopToJson(row) };
    },
  );

  app.get(
    '/api/v1/photo/journey/state',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyState',
        tags: TAG,
        summary: '旅程回放：落库状态（是否已建、上次构建时间、上次错误）',
        response: { 200: ref('PhotoJourneyState'), 400: ref('PhotoJourneyError') },
      },
    }),
    async (req: any) => {
      const uid = String(req.user?.sub || '');
      return stateOf(k, uid);
    },
  );

  app.post(
    '/api/v1/photo/journey/trips/:id/dissolve',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyDissolve',
        tags: TAG,
        summary: '旅程回放：打散（合并出来的趟还原成合并前各趟；普通趟按最长一段拆成两趟）',
        response: {
          200: ref('PhotoJourneyDissolveOk'),
          400: ref('PhotoJourneyError'),
          404: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const id = String((req.params || {}).id || '');
      await tableReady(k, uid);
      const row = await getTripRow(k, uid, id);
      if (!row) {
        return reply.code(404).send({ error: Err.notFound, message: 'trip not found', code: 'trip-not-found' });
      }
      const rowStart = Number(row.start_at);
      const rowEnd = Number(row.end_at);
      const ops = await listOps(k, uid);

      // 已撤销的合并
      const undone = new Set<string>();
      for (const op of ops) {
        if (op.kind !== 'unmerge') continue;
        try {
          const p = JSON.parse(op.payload_json || '{}') as { mergeOpId?: string };
          if (p.mergeOpId) undone.add(String(p.mergeOpId));
        } catch {
          /* ignore */
        }
      }

      // 是不是某次合并的产物：找最近一条仍生效、且整段覆盖这趟的 merge 配方
      interface MergeCandidate {
        index: number;
        op: TripOpRow;
        ranges: Array<[number, number]>;
        members?: Array<{ start: number; end: number; photoCount: number; inferredCount: number; libraryIds: string[] }>;
        /** 当前这趟覆盖了合并总时间窗的比例：≈1 = 完整合并结果；明显小于 1 = 合并后又被拆过 */
        coverage: number;
      }
      let target: MergeCandidate | null = null;
      for (let i = 0; i < ops.length; i += 1) {
        const op = ops[i];
        if (op.kind !== 'merge' || undone.has(String(op.id))) continue;
        let p: { ranges?: unknown; members?: unknown };
        try {
          p = JSON.parse(op.payload_json || '{}');
        } catch {
          continue;
        }
        const ranges = (Array.isArray(p.ranges) ? p.ranges : [])
          .map((r) => [Number((r as unknown[])[0]), Number((r as unknown[])[1])] as [number, number])
          .filter((r) => Number.isFinite(r[0]) && Number.isFinite(r[1]));
        if (ranges.length < 2) continue;
        const s = Math.min(...ranges.map((r) => r[0]));
        const e = Math.max(...ranges.map((r) => r[1]));
        const overlap = Math.min(rowEnd, e) - Math.max(rowStart, s);
        const coverage = overlap <= 0 ? 0 : overlap / Math.max(1, e - s);
        // 这趟落在成员时间窗里的比例：合并后被拆开的碎片会命中；夹在两次成员之间、
        // 时间上恰好落在合并总窗口里的无关旅程（比如两趟之间的另一趟短行）不会命中
        const rowSpan = Math.max(1, rowEnd - rowStart);
        const memberOverlap = ranges.reduce(
          (sum, [rs, re]) => sum + Math.max(0, Math.min(rowEnd, re) - Math.max(rowStart, rs)),
          0,
        );
        const memberRatio = memberOverlap / rowSpan;
        if ((coverage >= 0.9 || memberRatio >= 0.5) && rowStart >= s - 3600 && rowEnd <= e + 3600) {
          target = {
            index: i,
            op,
            ranges,
            members: Array.isArray(p.members) ? (p.members as MergeCandidate['members']) : undefined,
            coverage,
          };
        }
      }

      if (target) {
        // 合并之后已经被拆开（当前只是其中一段）：不硬撤销合并，提示到回放页单独拆分
        if (target.coverage < 0.9) {
          return reply
            .code(400)
            .send({ error: Err.badRequest, message: 'merged trip was split afterwards', code: 'dissolve-split' });
        }
        // 合并之后又被拆过：不硬撤销合并，让用户去回放页单独处理
        for (let j = target.index + 1; j < ops.length; j += 1) {
          const op = ops[j];
          if (op.kind !== 'split') continue;
          let p: { range?: unknown };
          try {
            p = JSON.parse(op.payload_json || '{}');
          } catch {
            continue;
          }
          if (!Array.isArray(p.range)) continue;
          const rs = Number(p.range[0]);
          const re = Number(p.range[1]);
          if (!Number.isFinite(rs) || !Number.isFinite(re)) continue;
          const overlap = Math.min(rowEnd, re) - Math.max(rowStart, rs);
          if (overlap > 0 && overlap / Math.max(1, rowEnd - rowStart) >= 0.2) {
            return reply
              .code(400)
              .send({ error: Err.badRequest, message: 'merged trip was split afterwards', code: 'dissolve-split' });
          }
        }

        await addUnmergeOp(k, uid, {
          mergeOpId: String(target.op.id),
          ranges: target.ranges,
          members: target.members,
        });
        await ensureBuilt(k, { uid });
        // 撤销合并后清掉合并时写的自定义标题（第一段沿用原 id）
        await clearTripTitle(k, uid, String(row.id));

        const after = await listTripRows(k, { uid, includeHidden: true });
        const restored: SummaryJson[] = [];
        for (const [s, e] of target.ranges) {
          let bestRow: TripRow | null = null;
          let bestScore = 0;
          for (const r of after) {
            const ov = Math.min(Number(r.end_at), e) - Math.max(Number(r.start_at), s);
            if (ov <= 0) continue;
            const score = ov / Math.max(1, Math.min(Number(r.end_at) - Number(r.start_at), e - s));
            if (score > bestScore) {
              bestScore = score;
              bestRow = r;
            }
          }
          if (bestRow && bestScore >= 0.5) {
            const hit = summaryOfRow(bestRow, 1) as SummaryJson;
            if (!restored.some((x) => x.id === hit.id)) restored.push(hit);
          }
        }
        restored.sort((a, b) => a.startAt - b.startAt);
        if (restored.length < 2) {
          return reply.code(400).send({ error: Err.badRequest, message: 'dissolve produced nothing', code: 'dissolve-failed' });
        }
        await logJourneyOp(k, uid, 'journey_dissolve', [String(row.id)], {
          mode: 'unmerge',
          mergeOpId: String(target.op.id),
          trips: restored.map((t) => t.id),
        });
        return { ok: true, trips: restored, mode: 'unmerge' };
      }

      // 普通趟：按最长一段移动的中点拆成两趟（与客户端列表页拆分口径一致）
      const stopRows = await stopsOf(k, String(row.id));
      if (stopRows.length < 2) {
        return reply.code(400).send({ error: Err.badRequest, message: 'nothing to split', code: 'dissolve-not-possible' });
      }
      let bestDepart = 0;
      let bestArrive = 0;
      for (let i = 1; i < stopRows.length; i += 1) {
        const depart = Number(stopRows[i - 1].leave_at);
        const arrive = Number(stopRows[i].arrive_at);
        if (arrive - depart > bestArrive - bestDepart) {
          bestDepart = depart;
          bestArrive = arrive;
        }
      }
      const at = Math.floor((bestDepart + bestArrive) / 2);
      if (at <= rowStart + 600 || at >= rowEnd - 600) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split point at edge', code: 'split-at-edge' });
      }
      const leftCount = stopRows.filter((s) => Number(s.arrive_at) < at).length;
      if (leftCount === 0 || leftCount === stopRows.length) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split point between stops', code: 'split-no-anchor' });
      }

      await addSplitOp(k, uid, [rowStart, rowEnd], at, String(row.id));
      await ensureBuilt(k, { uid });
      const left = await getTripRow(k, uid, String(row.id));
      const right = await getTripRow(k, uid, `${String(row.id)}_${at.toString(36)}`);
      if (!left || !right || String(left.id) === String(right.id) || Number(left.start_at) > Number(right.start_at)) {
        return reply.code(400).send({ error: Err.badRequest, message: 'split produced nothing', code: 'split-failed' });
      }
      await logJourneyOp(k, uid, 'journey_dissolve', [String(row.id)], {
        mode: 'split',
        at,
        left: String(left.id),
        right: String(right.id),
      });
      return { ok: true, trips: [summaryOfRow(left, 1), summaryOfRow(right, 1)], mode: 'split' };
    },
  );

  app.get(
    '/api/v1/photo/journey/regions',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyRegions',
        tags: TAG,
        summary: '旅程回放：可选的省份与城市（来自离线行政区划，与旅程地名解析同源）',
        response: { 200: ref('PhotoJourneyRegionList') },
      },
    }),
    async () => ({ items: listChinaRegions() }),
  );

  app.get(
    '/api/v1/photo/journey/home',
    secured('photo:read', {
      schema: {
        operationId: 'photoJourneyHome',
        tags: TAG,
        summary: '旅程回放：当前账号设置的家（省 / 市）与是否屏蔽家所在城市的旅程',
        response: { 200: ref('PhotoJourneyHome') },
      },
    }),
    async (req: any) => {
      const uid = String(req.user?.sub || '');
      const home = await getHome(k, uid);
      if (!home) return { configured: false, province: '', city: '', block: false };
      return { configured: true, province: home.province, city: home.city, block: home.block };
    },
  );

  app.put(
    '/api/v1/photo/journey/home',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneySetHome',
        tags: TAG,
        summary: '旅程回放：设置 / 更换家的城市，并开关「屏蔽当前城市」',
        body: ref('PhotoJourneyHomeBody'),
        response: {
          200: ref('PhotoJourneyHome'),
          400: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any, reply: any) => {
      const uid = String(req.user?.sub || '');
      const body = (req.body || {}) as { province?: unknown; city?: unknown; block?: unknown };
      const province = String(body.province || '').trim();
      const city = String(body.city || '').trim();
      if (!province || !city) {
        return reply.code(400).send({ error: Err.badRequest, message: 'province and city required', code: 'home-invalid-region' });
      }
      const regions = listChinaRegions();
      if (regions.length > 0) {
        const prov = regions.find((r) => r.province === province);
        if (!prov || !prov.cities.includes(city)) {
          return reply.code(400).send({ error: Err.badRequest, message: 'unknown region', code: 'home-invalid-region' });
        }
      }
      const block = body.block !== false;
      const prev = await getHome(k, uid);
      const saved = await setHome(k, uid, { province, city, block });
      // 首次设家 / 换了城市：真正重新识别（清旧旅程与合并/拆分画面，按新的家从原始照片重算）
      const cityChanged = !prev || prev.province !== saved.province || prev.city !== saved.city;
      if (cityChanged) {
        await clearJourneyDerived(k, uid);
        await ensureBuilt(k, { uid });
      }
      await logJourneyOp(k, uid, 'journey_home', [], {
        province: saved.province,
        city: saved.city,
        block: saved.block,
        rebuilt: cityChanged,
      });
      return { configured: true, ...saved };
    },
  );

  app.post(
    '/api/v1/photo/journey/rebuild',
    secured('photo:write', {
      schema: {
        operationId: 'photoJourneyRebuild',
        tags: TAG,
        summary: '旅程回放：真正重新识别（打散已合并的旅程、清旧结果，按原始照片全量重算；排除截图与在家城市的日常照）',
        response: {
          200: ref('PhotoJourneyState'),
          400: ref('PhotoJourneyError'),
        },
      },
    }),
    async (req: any) => {
      const uid = String(req.user?.sub || '');
      await clearJourneyDerived(k, uid);
      await ensureBuilt(k, { uid });
      const st = await stateOf(k, uid);
      await logJourneyOp(k, uid, 'journey_rebuild', [], { tripCount: st.tripCount, lastError: st.lastError });
      return st;
    },
  );
}
