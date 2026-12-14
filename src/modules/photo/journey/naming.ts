import { chinaPlacePath, locateInChina } from '../geo/china';
import { describePlace } from '../geo/place-label';

/**
 * 地名与标题模板（对应设计稿 ⑤.6）。
 *
 * 三级回退，绝不产出英文串：
 *   ① 国内离线行政区划（省 / 市 / 区，`vendor/geo/china-divisions.json`）；
 *   ② GeoNames 最近地名（国外只取中文国家名，城市名多为英文，用户明确不要）；
 *   ③ 都取不到 → 空串，客户端隐藏地名那行。
 *
 * 为什么把「市」单独留一个字段：跨城判定和标题模板都要用「市」，而展示名在
 * 景区场景下用「区」更准（阳朔县 / 西湖区），两者不是一回事。
 */
export interface PlaceNames {
  /** 展示名：区 > 市 > 省，取不到空串 */
  name: string;
  /** 市级名：跨城判定 / 标题模板 */
  city: string;
  /** 省级名；国外给国家中文名 */
  province: string;
}

const EMPTY: PlaceNames = { name: '', city: '', province: '' };

/** 地理反查有缓存：同一趟动辄几十个点，省 / 市 反查是纯 CPU 的 bbox 遍历 */
const cache = new Map<string, PlaceNames>();
const CACHE_MAX = 4000;

export function placeNamesOf(lat: number, lng: number, geohash5 = ''): PlaceNames {
  if (!Number.isFinite(lat) || !Number.isFinite(lng) || (lat === 0 && lng === 0)) return EMPTY;
  // 格粒度缓存（geohash5 ≈ 4.9km）：一个景区几十张照片只查一次
  const key = geohash5 || `${lat.toFixed(2)},${lng.toFixed(2)}`;
  const hit = cache.get(key);
  if (hit) return hit;

  let out: PlaceNames;
  const loc = locateInChina(lat, lng);
  if (loc) {
    const name = loc.district || loc.city || loc.province || '';
    out = { name, city: loc.city || loc.province || '', province: loc.province || '' };
  } else {
    // 国外 / 海上 / 边界外：只保留中文国家名，城市名留给 P1 的多语言地名库
    const country = describePlace(geohash5, lat, lng, 'zh-CN');
    out = country ? { name: country, city: '', province: country } : EMPTY;
  }

  if (cache.size > CACHE_MAX) cache.clear();
  cache.set(key, out);
  return out;
}

/** 站点展示名：能到区就「市 · 区」，只到市就「市」，都没有就空串 */
export function stopLabelOf(p: PlaceNames): string {
  if (p.name && p.city && p.name !== p.city) return `${p.city} · ${p.name}`;
  return p.name || p.city || p.province || '';
}

/** 行政区划整串，给「为什么是这个名字」留证据（日志 / 调试用） */
export function fullPlacePath(lat: number, lng: number): string {
  return chinaPlacePath(lat, lng);
}

export interface TitleInput {
  origin: PlaceNames;
  destination: PlaceNames;
  km: number;
  days: number;
  stops: number;
  oneDay: boolean;
  sameCity: boolean;
}

/**
 * 标题模板（六种形态，见设计稿 ⑤.6）：
 *   ① 跨城：`广州 → 阳朔`（起终点不同市）
 *   ② 同城但跨度大：`广州 → 从化`（用目的地展示名）
 *   ③ 一日往返：`广州 · 顺德一日`
 *   ④ 单站：`广州 · 天河`
 *   ⑤ 国外：`日本 · 京都`
 *   ⑥ 全失败：`2026-10-02 · 3 天`（不显示经纬度）
 */
export function tripTitleOf(input: TitleInput, startAt: number): string {
  // 标题优先用「市」：区名单独出现是「八步区 → 阳朔县」，读起来像两个街道办；
  // 只有市为空（国外 / 只解析到省）才退到展示名。
  const o = input.origin.city || input.origin.name;
  const d = input.destination.city || input.destination.name;
  if (o && d && !input.sameCity) return `${o} → ${d}`;
  if (o && d && input.km >= 80) return `${o} → ${d}`;
  if (o && input.oneDay) return d && d !== o ? `${o} · ${d}一日` : `${o} · 一日往返`;
  if (o && input.stops <= 1) return d && d !== o ? `${o} · ${d}` : o;
  if (o && d) return `${o} · ${d}`;
  if (o) return o;
  const day = new Date(startAt * 1000);
  const p = (n: number) => String(n).padStart(2, '0');
  return `${day.getFullYear()}-${p(day.getMonth() + 1)}-${p(day.getDate())} · ${input.days} 天`;
}
