import { proxyFetch } from '../../../kernel/proxy-fetch';

/**
 * 日本片库：**番号优先**刮削。
 *
 * 决策顺序：番号源（javbus → javdb → avsox）→ 失败才回退 TMDB。
 * 为什么番号优先：TMDB 上大量 AV 条目是「标题 == 搜索词 + overview 全是 1」的垃圾条目，
 * 先走番号源能避开这类脏数据；番号源全挂时才回退，且回退前用 `looksJunkTmdbMatch` 过滤。
 *
 * 站点结构随时会变，解析一律**宽松正则 + 精确番号比对**，任何异常都返回 null（不阻断扫描）。
 *
 * 抓取层的三个硬约束（踩过坑，别再退回去）：
 *   1. 必须带**真实浏览器 UA**。默认 UA 是 `ColaNasOs/1.0` 时 javbus 直接给验证页、javdb 直接 403。
 *   2. javbus / avsox 有**年龄确认墙**：不带 `age=verified` 只会拿到 "Age Verification" 页面，
 *      页面能 200 但里面没有任何作品信息 —— 表现为「所有番号都刮不到」。
 *   3. javbus 的搜索就是**详情页直达**（`/{番号}`），没有中转搜索结果页，
 *      不能套 javdb 那套「先搜再挑链接」，否则永远挑不到链接。
 */
export type JpSource = 'javdb' | 'javbus' | 'avsox' | 'r18dev' | 'metatube';

/**
 * 源顺序：javbus（HTML，有码覆盖最广）→ javdb（HTML，有码补充）→ r18.dev（JSON 兜底）。
 *
 * avsox 曾排第三，但 2026 年前后改版成 Vue SPA，旧 `/cn/search/{番号}` 只剩 1365 字节空壳、
 * 页面数据全靠 JS 异步加载，HTML 正则解析必然拿到空内容 —— 已从默认顺序移除（类型保留，
 * 需要时可手动 `opts.order` 注入）。r18.dev 是纯 JSON API、无 Cloudflare，实测可覆盖部分
 * javbus/javdb 缺失的片，且不依赖 HTML 结构，改版风险低，故接替其位置。
 */
export const JP_SOURCE_ORDER: JpSource[] = ['javbus', 'javdb', 'r18dev'];

const BROWSER_UA =
  'Mozilla/5.0 (Windows NT 10.0; Win64; x64) AppleWebKit/537.36 (KHTML, like Gecko) ' +
  'Chrome/122.0.0.0 Safari/537.36';

/** 每个源的请求头：UA + 年龄墙 cookie。少一个都会静默抓空。 */
const SOURCE_HEADERS: Record<JpSource, Record<string, string>> = {
  javbus: {
    'user-agent': BROWSER_UA,
    accept: 'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
    'accept-language': 'zh-CN,zh;q=0.9,ja;q=0.8,en;q=0.7',
    cookie: 'age=verified; existmag=mag; dv=1',
  },
  avsox: {
    'user-agent': BROWSER_UA,
    accept: 'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
    'accept-language': 'zh-CN,zh;q=0.9,ja;q=0.8,en;q=0.7',
    cookie: 'age=verified; existmag=mag; dv=1',
  },
  javdb: {
    'user-agent': BROWSER_UA,
    accept: 'text/html,application/xhtml+xml,application/xml;q=0.9,*/*;q=0.8',
    'accept-language': 'zh-CN,zh;q=0.9,ja;q=0.8,en;q=0.7',
    cookie: 'over18=1; locale=zh',
  },
  // r18.dev 是 JSON API，不带 cookie；accept 声明 JSON 便于服务端走 API 分支
  r18dev: {
    'user-agent': BROWSER_UA,
    accept: 'application/json, text/html, */*',
    'accept-language': 'ja,en;q=0.8,zh;q=0.5',
  },
  // MetaTube 是内网本地服务，走直连（不继承代理），这里只占位以满足 Record 类型
  metatube: {
    accept: 'application/json',
  },
};

/** avsox 域名换得勤，主域挂了换镜像；连续失败两次就在本次进程内停用它 */
const AVSOX_HOSTS = ['https://avsox.health', 'https://avsox.click', 'https://avsox.monster'];
const avsoxHost = 0;
let avsoxFails = 0;

export interface JpScrapeResult {
  source: JpSource;
  code: string;
  title: string;
  coverUrl: string | null;
  actors: string[];
  tags: string[];
  releasedAt: string | null;
  /** 厂牌 / メーカー（javbus 的「發行商」），没有就是 null */
  studio?: string | null;
  /** 导演，没有就是 null */
  director?: string | null;
  /** 片长（分钟），没抓到就是 0 */
  runtimeMin?: number;
  /** JavDB 评价人数（其它源没有，抓不到就是 0）—— 演员/作品综合排序的首要档位 */
  votes: number;
  /** JavDB 评分（0 = 没抓到） */
  score: number;
}

export interface JpScrapeOptions {
  timeoutMs?: number;
  /** 注入 fetch 便于测试；缺省用全局 fetch */
  fetchImpl?: typeof fetch;
  order?: JpSource[];
  /** MetaTube 本地服务地址（如 http://192.168.1.10:8900），配了才把它作为额外源追加到末尾 */
  metaTubeBase?: string;
  /** MetaTube 搜索优先站点，缺省 FANZA */
  metaTubeProvider?: string;
  /** 诊断模式：跳过「本进程内已屏蔽」的短路，让每个源都真打一次 */
  probe?: boolean;
}

function searchUrl(source: JpSource, code: string): string {
  const q = encodeURIComponent(code);
  if (source === 'javdb') return `https://javdb.com/search?q=${q}&f=all`;
  if (source === 'javbus') return `https://www.javbus.com/${q}`;
  // r18.dev：dvd_id 直查（实测最稳）；查不到再由调用方判定未命中，不做 content_id 构造
  if (source === 'r18dev') return `https://r18.dev/videos/vod/movies/detail/-/dvd_id=${q}/json`;
  // metatube 的 URL 依赖运行时 base，由调用分支自行拼接；此处仅占位
  if (source === 'metatube') return '';
  return `${AVSOX_HOSTS[avsoxHost % AVSOX_HOSTS.length]}/cn/search/${q}`;
}

/** 番号归一：去掉分隔符与大小写，用于「页面上真的是这个番号吗」的判定 */
export function codeKey(text: string): string {
  return String(text || '')
    .toUpperCase()
    .replace(/[^A-Z0-9]/g, '');
}


/**
 * 从搜索结果页里挑「番号精确匹配」的详情链接。
 * javdb 的坑：搜索页第一行常是同一演员的其他作品，必须按链接文本/strong 里的番号精确比对，
 * 否则点进错误详情页，刮出来的标题和封面全是别人的。
 */
export function pickExactCodeLink(html: string, code: string): string | null {
  const norm = code.toUpperCase().replace(/[^A-Z0-9]/g, '');
  const re = /<a[^>]+href="([^"]+)"[^>]*>([\s\S]{0,200}?)<\/a>/gi;
  let m: RegExpExecArray | null;
  while ((m = re.exec(html)) !== null) {
    const href = m[1];
    const text = m[2]
      .replace(/<[^>]+>/g, ' ')
      .toUpperCase()
      .replace(/[^A-Z0-9]/g, '');
    if (text.includes(norm) && /\/v\/|\/movie\//.test(href)) {
      return href.startsWith('http') ? href : new URL(href, 'https://javdb.com').toString();
    }
  }
  return null;
}

/** TMDB 垃圾条目：标题与搜索词相同、且 overview 是「1111…」这类占位 */
export function looksJunkTmdbMatch(
  candidate: { title?: string | null; overview?: string | null },
  query: string,
): boolean {
  const title = String(candidate.title || '')
    .toLowerCase()
    .replace(/\s+/g, '');
  const q = String(query || '')
    .toLowerCase()
    .replace(/\s+/g, '');
  if (!title) return true;
  const placeholder = /^[0-9\W_]{0,}$/.test(String(candidate.overview || '').trim());
  return title === q && placeholder;
}

function meta(html: string, patterns: RegExp[]): string | null {
  for (const re of patterns) {
    const m = re.exec(html);
    if (m && m[1]) return m[1].trim();
  }
  return null;
}

function parseDetail(html: string, source: JpSource, code: string): JpScrapeResult | null {
  const rawTitle =
    meta(html, [
      /<h2[^>]*class="[^"]*title[^"]*"[^>]*>([\s\S]*?)<\/h2>/i,
      /<title>([\s\S]*?)<\/title>/i,
    ])
      ?.replace(/<[^>]+>/g, ' ')
      .replace(/\s+/g, ' ')
      .trim() ?? '';
  // javbus/avsox 的 <title> 是「番号 标题 - 站点名」，去掉站点后缀与开头的番号
  const title = rawTitle
    .replace(/\s*[-|｜]\s*(JavBus|JavDB|AVSOX|javdb\.com)\s*$/i, '')
    .replace(new RegExp('^' + code.replace(/[.*+?^${}()|[\]\\]/g, '\\$&') + '\\s*[-–—]?\\s*', 'i'), '')
    .trim();
  if (!title) return null;

  const coverUrl =
    meta(html, [
      /<a[^>]+class="[^"]*bigImage[^"]*"[^>]+href="([^"]+)"/i,
      /<meta[^>]+property="og:image"[^>]+content="([^"]+)"/i,
      /<img[^>]+class="[^"]*video-cover[^"]*"[^>]+src="([^"]+)"/i,
      /<img[^>]+id="[^"]*sample-watermark[^"]*"[^>]+src="([^"]+)"/i,
    ]) ?? null;
  const coverAbs = coverUrl
    ? coverUrl.startsWith('http')
      ? coverUrl
      : new URL(coverUrl, coverBase(source)).toString()
    : null;

  // 演员：javdb 走 /actors/，javbus / avsox 走 /star/（链接里常带 title 属性）
  const actors = [
    ...html.matchAll(/\/actors?\/[^"]+"[^>]*>([^<]{1,40})</gi),
    ...html.matchAll(/\/star\/[^"]*"[^>]*?(?:title="([^"]{1,40})"|>([^<]{1,40})<)/gi),
  ]
    .map((m) => (m[1] ?? m[2] ?? '').trim())
    .filter(Boolean);
  // 分类：javdb 走 /tags/，javbus / avsox 走 /genre/
  const tags = [
    ...html.matchAll(/\/tags?\/[^"]+"[^>]*>([^<]{1,40})</gi),
    ...html.matchAll(/\/genre\/[^"]*"[^>]*>([^<]{1,40})</gi),
  ]
    .map((m) => m[1].trim())
    .filter(Boolean);
  const releasedAt =
    meta(html, [/(\d{4}-\d{2}-\d{2})/, /(\d{4}\/\d{2}\/\d{2})/])?.replace(/\//g, '-') ?? null;

  // 厂牌 / 导演 / 片长：javbus 是「發行商:」「導演:」「長度: 187分鐘」
  const studio = meta(html, [/\/studio\/[^"]*"[^>]*>([^<]{1,60})</i])?.trim() ?? null;
  const director = meta(html, [/\/director\/[^"]*"[^>]*>([^<]{1,40})</i])?.trim() ?? null;
  const runtimeHit = /(\d{2,4})\s*(?:分鐘|分钟|分|min)/i.exec(html);
  const runtimeMin = runtimeHit ? Number(runtimeHit[1]) || 0 : 0;

  const votes = parseVotes(html);
  const score = parseScore(html);

  return {
    source,
    code,
    title: title.slice(0, 200),
    coverUrl: coverAbs,
    actors: [...new Set(actors)].slice(0, 20),
    tags: [...new Set(tags)].slice(0, 20),
    releasedAt,
    studio,
    director,
    runtimeMin,
    votes,
    score,
  };
}

/**
 * 解析 r18.dev 的 `/detail/-/dvd_id={番号}/json` 返回。
 *
 * 两个必守的约束：
 *   1. **必须校验番号**：r18.dev 对查不到的番号会做模糊匹配，返回一部毫不相干的片，
 *      且它的 `dvd_id` 可能是 null。不加校验就会把别人的标题/封面写成这部片的 —— 
 *      参考 javinizer-go 记过的 ABF-030 脏数据坑。
 *   2. **标题优先 japanese**：`title_ja` 有就用日文原题，与 javbus/javdb 口径一致；
 *      退回 `title`（多为英文罗马字）。
 * r18.dev 不提供评分/评价人数，votes/score 一律填 0（排序自然降级，不编数据）。
 */
export function parseR18Dev(json: unknown, code: string): JpScrapeResult | null {
  if (!json || typeof json !== 'object') return null;
  const o = json as Record<string, any>;
  const dvd = String(o.dvd_id ?? '').trim();
  const cid = String(o.content_id ?? '').trim();
  const want = codeKey(code);
  if (!want) return null;

  // 校验：有 dvd_id 就必须精确相等；没有 dvd_id 时要求 content_id 同时含系列字母与号码。
  // 注意 r18.dev 的 `dvd_id=` 端点常常只回 content_id、不回 dvd_id，所以兜底分支是常态而非例外。
  // codeKey() 输出大写，比较前一律归一成大写（曾因这里用了 toLowerCase 导致全部判 null）。
  if (codeKey(dvd)) {
    if (codeKey(dvd) !== want) return null;
  } else {
    const m = /^([A-Z]+)-?(\d+)$/i.exec(code.replace(/\s+/g, ''));
    if (!m) return null;
    const cidKey = codeKey(cid);
    if (!cidKey.includes(m[1].toUpperCase()) || !cidKey.includes(m[2])) return null;
  }

  const title = String(o.title_ja || o.title || '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!title) return null;

  const actors = Array.isArray(o.actresses)
    ? o.actresses.map((a: any) => String(a?.name ?? '').trim()).filter(Boolean)
    : [];
  const tags = Array.isArray(o.categories)
    ? o.categories.map((c: any) => String(c?.name ?? '').trim()).filter(Boolean)
    : [];

  const jacket = o.images?.jacket_image ?? {};
  const rawCover = String(jacket.large2 || jacket.large || '').trim();
  const coverUrl = /^https?:\/\//i.test(rawCover) ? rawCover : null;

  const runtimeMin = Number(o.runtime_minutes) || 0;
  const releasedAt = String(o.release_date ?? '').trim() || null;

  return {
    source: 'r18dev',
    code,
    title: title.slice(0, 200),
    coverUrl,
    actors: [...new Set(actors)].slice(0, 20),
    tags: [...new Set(tags)].slice(0, 20),
    releasedAt,
    studio: o.maker?.name ? String(o.maker.name) : null,
    director: o.director ? String(o.director) : null,
    runtimeMin,
    votes: 0,
    score: 0,
  };
}

/**
 * 解析 MetaTube（metatube-sdk-go）返回的单部 movie 对象。
 *
 * MetaTube 是内网聚合服务，一个接口覆盖 FANZA/JavBus/JAV321/FC2/HEYZO/1Pondo 等 30 站，
 * 是本项目覆盖「无码 / 素人」片（javbus、r18.dev 都没有的那些）的关键补充。
 * 字段契约见 metatube-community/metatube-sdk-go。**注意：无实例时未做真实联调**，
 * 仅按公开契约与容错映射实现——用户部署 MetaTube 并配 base 后才会走这里。
 */
export function parseMetaTube(m: unknown, code: string, provider: string): JpScrapeResult | null {
  if (!m || typeof m !== 'object') return null;
  const o = m as Record<string, any>;
  // 校验番号：MetaTube 若做了 fallback 可能返回别的片
  const num = String(o.number || o.id || '').trim();
  if (num && codeKey(num) && codeKey(num) !== codeKey(code)) return null;
  const title = String(o.title_ja || o.title || o.name || '')
    .replace(/\s+/g, ' ')
    .trim();
  if (!title) return null;
  const pickNames = (arr: unknown): string[] =>
    Array.isArray(arr)
      ? arr.map((x: any) => String(typeof x === 'string' ? x : (x?.name ?? '')).trim()).filter(Boolean)
      : [];
  const cover = String(o.big_cover_url || o.cover_url || o.poster_url || '').trim();
  const runtimeMin = Number(o.runtime ?? o.runtime_minutes) || 0;
  return {
    source: 'metatube',
    code,
    title: title.slice(0, 200),
    coverUrl: /^https?:\/\//i.test(cover) ? cover : null,
    actors: [...new Set(pickNames(o.actors))].slice(0, 20),
    tags: [...new Set(pickNames(o.genres))].slice(0, 20),
    releasedAt: String(o.release_date ?? o.releaseDate ?? '').trim() || null,
    studio: o.maker ? String(o.maker) : o.studio ? String(o.studio) : null,
    director: o.director ? String(o.director) : null,
    runtimeMin,
    votes: 0,
    score: 0,
    // 记录该结果来自哪个 provider，便于日志排查
    ...(provider ? { provider } : {}),
  } as JpScrapeResult;
}

function coverBase(source: JpSource): string {
  if (source === 'javbus') return 'https://www.javbus.com';
  if (source === 'avsox') return AVSOX_HOSTS[avsoxHost % AVSOX_HOSTS.length];
  return 'https://javdb.com';
}


/**
 * 评价人数：JavDB 详情页是 `4.21分, 由4838人評價`（繁体）/ `由 4838 人评价`。
 * 只认带「人」字的那个数字 —— 页面上还有海报尺寸、时长等一堆数字，乱抓会把
 * 时长当热度，排序立刻变成「越长的片越热」。
 */
export function parseVotes(html: string): number {
  const m =
    /由\s*([\d,]{1,9})\s*人\s*(?:評價|评价|評分|评分)/i.exec(html) ??
    /([\d,]{1,9})\s*人\s*(?:評價|评价|評分|评分)/i.exec(html);
  if (!m) return 0;
  const n = Number(String(m[1]).replace(/,/g, ''));
  return Number.isFinite(n) && n > 0 ? n : 0;
}

/** 评分：`4.21分` / `score: 4.21`；超过 10 的当作误抓丢掉 */
export function parseScore(html: string): number {
  const m = /([\d.]{1,4})\s*分(?:,|\s|<)/.exec(html) ?? /"ratingValue"\s*:\s*"?([\d.]+)/i.exec(html);
  if (!m) return 0;
  const n = Number(m[1]);
  return Number.isFinite(n) && n > 0 && n <= 10 ? Math.round(n * 100) / 100 : 0;
}

/**
 * javdb 需要先访问一次首页拿 `_jdb_session`，否则 `/search` 一律 403。
 * 会话 cookie 有效期两周，拿到后在进程内一直复用。
 */
let javdbCookie = '';
/** 一旦本次进程确认 javdb 要登录（302 /login），就跳过它，别让每部都白等超时 */
let javdbBlocked = false;

async function ensureJavdbCookie(fetchImpl: typeof fetch, timeoutMs: number): Promise<void> {
  if (javdbCookie) return;
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetchImpl('https://javdb.com/', {
      signal: controller.signal,
      headers: SOURCE_HEADERS.javdb,
    });
    const reader = (res.headers as unknown as { getSetCookie?: () => string[] }).getSetCookie;
    const jar = typeof reader === 'function' ? reader.call(res.headers) : [];
    const parts = jar.map((c) => c.split(';')[0].trim()).filter(Boolean);
    if (parts.length > 0) javdbCookie = parts.join('; ');
  } catch {
    // 拿不到就直连再试一次，失败也只是跳过这个源
  } finally {
    clearTimeout(timer);
  }
}

/** fetchText 的返回：带 HTTP 状态码，好让上层区分「404 确认无此片」和「0=网络失败」 */
interface FetchTextResult {
  text: string | null;
  /** 0 = 网络异常/超时（拿不到响应）；其余为真实 HTTP 状态 */
  status: number;
}

async function fetchText(
  url: string,
  fetchImpl: typeof fetch,
  timeoutMs: number,
  source: JpSource,
): Promise<FetchTextResult> {
  const headers: Record<string, string> = { ...SOURCE_HEADERS[source] };
  if (source === 'javdb') {
    await ensureJavdbCookie(fetchImpl, timeoutMs);
    headers.referer = 'https://javdb.com/';
    if (javdbCookie) headers.cookie = `${javdbCookie}; over18=1; locale=zh`;
  }
  const controller = new AbortController();
  const timer = setTimeout(() => controller.abort(), timeoutMs);
  try {
    const res = await fetchImpl(url, { signal: controller.signal, headers });
    if (!res.ok) return { text: null, status: res.status };
    return { text: await res.text(), status: res.status };
  } catch {
    return { text: null, status: 0 };
  } finally {
    clearTimeout(timer);
  }
}

/**
 * 页面里是不是真的写到了这个番号。
 *
 * 年龄墙 / 404 页都会返回 200，只有比对番号才能确认抓到了真详情页 ——
 * 否则会把「Age Verification」当成作品标题写进 NFO。
 */
function pageHasCode(html: string, code: string): boolean {
  const key = codeKey(code);
  if (!key) return false;
  const head = html.slice(0, 4000);
  const title = /<title[^>]*>([\s\S]{0,200}?)<\/title>/i.exec(head);
  if (title && codeKey(title[1]).includes(key)) return true;
  const h3 = /<h3[^>]*>([\s\S]{0,200}?)<\/h3>/i.exec(head);
  return Boolean(h3 && codeKey(h3[1]).includes(key));
}

/** 单个源的尝试结果，用于区分「确认无片」与「网络失败」 */
export type JpAttemptStatus = 'hit' | 'notfound' | 'error';
export interface JpScrapeAttempt {
  source: JpSource;
  status: JpAttemptStatus;
  /** 人读备注：fetch 失败 / 登录墙 / 页面无番号 / 404 等 */
  note?: string;
}
export interface JpScrapeTrace {
  hit: JpScrapeResult | null;
  attempts: JpScrapeAttempt[];
  /**
   * hit      = 命中
   * notfound = 至少一个源确认「查无此片」，可安全标记（写 nfo_updated_at 跳过）
   * network  = 无命中且主源(javbus)网络失败，结果不可信，**不能写死**，下次重试
   */
  reason: 'hit' | 'notfound' | 'network';
}

/**
 * 番号优先刮削（带诊断）。任一源成功即返回，并记录每个源的状态，
 * 让调用方能区分「确实没这部片」和「网络/代理挂了」——前者可标记跳过，
 * 后者必须下次重试，否则一次网络抖动就会把片子永久判死（2026-12-01 踩过：9 部片
 * 因一次 notfound 被写死 nfo_updated_at，源恢复后自动刮削再也够不到）。
 * 不做重试风暴：单源一次、超时即换下一个。
 */
export async function scrapeJpWithTrace(
  code: string,
  opts: JpScrapeOptions = {},
): Promise<JpScrapeTrace> {
  const attempts: JpScrapeAttempt[] = [];
  const clean = String(code || '')
    .trim()
    .toUpperCase();
  if (!clean) return { hit: null, attempts, reason: 'notfound' };
  const fetchImpl = opts.fetchImpl ?? (proxyFetch as unknown as typeof fetch);
  const timeoutMs = Math.max(1000, opts.timeoutMs ?? 8000);
  const push = (source: JpSource, status: JpAttemptStatus, note?: string): void => {
    attempts.push({ source, status, note });
  };

  // 配了 MetaTube 才把它作为额外源追加到末尾（它是内网聚合服务，覆盖面最广但需自建）
  const sourceOrder: JpSource[] =
    opts.order ?? (opts.metaTubeBase ? [...JP_SOURCE_ORDER, 'metatube'] : JP_SOURCE_ORDER);
  for (const source of sourceOrder) {
    if (!opts.probe) {
      if (source === 'avsox' && avsoxFails >= 2) continue;
      if (source === 'javdb' && javdbBlocked) continue;
    }
    // MetaTube：内网本地服务，走全局 fetch 直连（不继承代理，内网地址走代理会失败）
    if (source === 'metatube') {
      const base = String(opts.metaTubeBase || '').trim().replace(/\/+$/, '');
      if (!base) {
        push(source, 'error', 'no base');
        continue;
      }
      const provider = opts.metaTubeProvider || 'FANZA';
      try {
        const u = `${base}/v1/movies/search?q=${encodeURIComponent(clean)}&provider=${encodeURIComponent(
          provider,
        )}&fallback=false`;
        const res = await fetch(u, {
          headers: { accept: 'application/json' },
          signal: AbortSignal.timeout(timeoutMs),
        });
        if (!res.ok) {
          push(source, res.status === 404 ? 'notfound' : 'error', 'mt http ' + res.status);
          continue;
        }
        const j = (await res.json()) as { data?: unknown };
        const arr = Array.isArray(j?.data) ? (j.data as unknown[]) : [];
        if (arr.length === 0) {
          push(source, 'notfound', 'mt empty');
          continue;
        }
        const parsed = parseMetaTube(arr[0], clean, provider);
        if (parsed) {
          push(source, 'hit');
          return { hit: parsed, attempts, reason: 'hit' };
        }
        push(source, 'notfound', 'mt parse empty');
      } catch {
        push(source, 'error', 'mt fetch failed');
      }
      continue;
    }
    const url = searchUrl(source, clean);
    const first = await fetchText(url, fetchImpl, timeoutMs, source);
    if (!first.text) {
      if (source === 'avsox') avsoxFails += 1;
      // 404 = 站点明确「无此片」(notfound)；0/403/429/5xx = 网络或拦截失败(error，可重试)
      push(source, first.status === 404 ? 'notfound' : 'error', 'http ' + first.status);
      continue;
    }
    const list = first.text;
    // javdb 2026-12 起对未登录搜索直接 302 到 /login：拿到的是登录页而非结果页。
    // 本进程内标记一次跳过，避免批量刮削时每部都白跑一次超时（r18.dev 已能兜底）。
    if (source === 'javdb' && /<title>\s*登入|\/log-?in|sign\s*in\s*-\s*javdb/i.test(list.slice(0, 3000))) {
      javdbBlocked = true;
      push(source, 'error', 'login wall');
      continue;
    }
    // javbus 的搜索地址本身就是详情页，直接解析；javdb / avsox 才需要先挑链接
    if (source === 'javbus') {
      if (!pageHasCode(list, clean)) {
        push(source, 'notfound', 'no code on page');
        continue;
      }
      const parsed = parseDetail(list, source, clean);
      if (parsed) {
        push(source, 'hit');
        return { hit: parsed, attempts, reason: 'hit' };
      }
      push(source, 'notfound', 'parse empty');
      continue;
    }
    // r18.dev 直接返回 JSON：解析失败（429/HTML 错误页）即视为网络异常，换下一源
    if (source === 'r18dev') {
      let json: unknown;
      try {
        json = JSON.parse(list);
      } catch {
        push(source, 'error', 'non-JSON');
        continue;
      }
      const parsed = parseR18Dev(json, clean);
      if (parsed) {
        push(source, 'hit');
        return { hit: parsed, attempts, reason: 'hit' };
      }
      push(source, 'notfound', 'r18 404/mismatch');
      continue;
    }
    const href = pickExactCodeLink(list, clean);
    if (!href) {
      if (source === 'avsox') avsoxFails += 1;
      push(source, 'notfound', 'no link');
      continue;
    }
    const detailRes = await fetchText(href, fetchImpl, timeoutMs, source);
    if (!detailRes.text) {
      if (source === 'avsox') avsoxFails += 1;
      push(source, detailRes.status === 404 ? 'notfound' : 'error', 'detail http ' + detailRes.status);
      continue;
    }
    const detail = detailRes.text;
    const parsed = parseDetail(detail, source, clean);
    if (parsed && pageHasCode(detail, clean)) {
      push(source, 'hit');
      return { hit: parsed, attempts, reason: 'hit' };
    }
    if (source === 'avsox') avsoxFails += 1;
    push(source, 'notfound', 'detail mismatch');
  }

  // 判定：主源 javbus 网络失败时结果不可信，判 network 以便重试；
  // 否则只要有一个源明确 notfound，就是 notfound。
  const javbus = attempts.find((a) => a.source === 'javbus');
  const reason: JpScrapeTrace['reason'] =
    javbus && javbus.status === 'error'
      ? 'network'
      : attempts.some((a) => a.status === 'notfound')
        ? 'notfound'
        : 'network';
  return { hit: null, attempts, reason };
}

/** 兼容包装：多数调用方只要命中结果 */
export interface JpSourceProbe {
  source: JpSource;
  /** 只表示「这一源单独打能不能命中」，不代表整条链路 */
  ok: boolean;
  status: 'hit' | 'notfound' | 'error' | 'skipped';
  ms: number;
  note?: string;
}

/**
 * 番号源连通性诊断（设置页「测试番号源」）。
 *
 * 为什么单独做：`scrapeJpWithTrace` 是「命中即停」，用户看到「没刮到」时分不清是
 * javbus 403、javdb 登录墙、r18 404，还是代理挂了。这里**逐源各打一次**（不复用
 * `javdbBlocked` / `avsoxFails` 的进程内屏蔽，诊断就是要看真实状态），
 * 每个源给出状态 + 耗时 + 一句人读备注。
 */
export async function probeJpSources(
  code: string,
  opts: JpScrapeOptions = {},
): Promise<JpSourceProbe[]> {
  const order: JpSource[] = opts.order ?? [...JP_SOURCE_ORDER];
  const sources = opts.metaTubeBase ? [...order, 'metatube' as JpSource] : order;
  const out: JpSourceProbe[] = [];
  for (const source of sources) {
    const started = Date.now();
    // 单源跑一次完整「抓 → 解析 → 精确番号比对」，和真实刮削共用一套逻辑
    const trace = await scrapeJpWithTrace(code, { ...opts, order: [source], probe: true });
    const attempt = trace.attempts.find((a) => a.source === source);
    out.push({
      source,
      ok: Boolean(trace.hit),
      status: attempt?.status ?? 'skipped',
      ms: Date.now() - started,
      note:
        attempt?.note ??
        (source === 'javdb' ? '本进程内已判定登录墙（重启服务后可再测）' : undefined),
    });
  }
  return out;
}

export async function scrapeJp(
  code: string,
  opts: JpScrapeOptions = {},
): Promise<JpScrapeResult | null> {
  return (await scrapeJpWithTrace(code, opts)).hit;
}

