import { Type } from '@sinclair/typebox';

/**
 * 旅程回放（Trip → Stop → Leg）的契约。
 *
 * 与 `map.ts` 的 `/photo/map/journey` **并存**：那个接口只给足迹地图画线，
 * 判据是「12 小时间隔」，段既不是一天也不是一趟出行。这里是新的一层结构，
 * 老接口在足迹页还在用，不许动。
 *
 * 取值约定（生成到客户端后照样能看懂）：
 *   - 长度单位 km，保留一位小数；时间一律「秒」（与 photo_items.taken_at 同口径）；
 *   - 取不到的地名给空串，**不给 null**，客户端拿空串就隐藏那一行；
 *   - `kind` / `mode` 用 String 而不是 union：契约生成器不为字面量联盟生成判空，
 *     客户端按字符串比对更省事，合法值写进 description 里。
 */

const Place = Type.Object(
  {
    name: Type.String({ description: '展示名（市或区级）；解析不到给空串' }),
    city: Type.String({ description: '市级名（跨城判定用）；解析不到给空串' }),
    province: Type.String({ description: '省级名；国外给国家中文名' }),
    latitude: Type.Number(),
    longitude: Type.Number(),
  },
  { $id: 'PhotoJourneyPlace' },
);

const TripSummary = Type.Object(
  {
    id: Type.String({ description: '`{yyyymmdd}_{geohash5}_{yyyymmdd}`，撞号追加 `_2`' }),
    title: Type.String({ description: '「广州 → 阳朔」这类可读标题；文案不做 i18n，属数据' }),
    startAt: Type.Integer(),
    endAt: Type.Integer(),
    days: Type.Integer({ description: '跨了几个日历日（≥1）' }),
    nights: Type.Integer({ description: '过夜数 = days - 1（不猜住宿）' }),
    km: Type.Number({ description: '相邻 Stop 直线距离之和，一位小数' }),
    photoCount: Type.Integer(),
    stopCount: Type.Integer(),
    origin: Type.Ref(Place),
    destination: Type.Ref(Place),
    placeChain: Type.Array(Type.String(), { description: '去重后的地点链，最多 4 个' }),
    coverPath: Type.String({ description: '封面照片相对路径；无可用照片给空串' }),
    mode: Type.String({ description: '主力交通方式 walk|bike|car|train|flight|unknown' }),
    inferredCount: Type.Integer({ description: '位置靠邻居推算的照片数' }),
    crossCity: Type.Boolean(),
    oneDay: Type.Boolean(),
    folded: Type.Boolean({ description: '未达 minStops，被折进「本地短行」' }),
    hidden: Type.Boolean({ description: '用户隐藏了这一趟（默认列表不返回）' }),
    libraryIds: Type.Array(Type.String(), {
      description: '这一趟的照片来自哪些「我能看见的库」（自己的 + 共享给我的），去重升序；跨库合并后会有多个',
    }),
  },
  { $id: 'PhotoJourneyTripSummary' },
);

const Stop = Type.Object(
  {
    id: Type.String(),
    seq: Type.Integer({ description: '第几站，从 1 开始' }),
    name: Type.String({ description: '站点名（市 · 区），取不到给空串' }),
    place: Type.String(),
    latitude: Type.Number(),
    longitude: Type.Number(),
    arriveAt: Type.Integer(),
    leaveAt: Type.Integer(),
    dwellMin: Type.Integer({ description: '停留分钟数，已补 15 分钟尾巴' }),
    photoCount: Type.Integer(),
    kind: Type.String({ description: 'home|lodging|scenic|city|transit' }),
    inferred: Type.Boolean(),
    coverPath: Type.String(),
  },
  { $id: 'PhotoJourneyStop' },
);

const Point = Type.Object(
  { latitude: Type.Number(), longitude: Type.Number() },
  { $id: 'PhotoJourneyPoint' },
);

const Leg = Type.Object(
  {
    seq: Type.Integer(),
    fromStopId: Type.String(),
    toStopId: Type.String(),
    departAt: Type.Integer(),
    arriveAt: Type.Integer(),
    km: Type.Number(),
    mode: Type.String({ description: 'walk|bike|car|train|flight|unknown' }),
    path: Type.Array(Type.Ref(Point), { description: '只有两端点：照片不是 GPS 记录仪，画曲线等于编造' }),
    photoCount: Type.Integer(),
  },
  { $id: 'PhotoJourneyLeg' },
);

const Frame = Type.Object(
  {
    id: Type.String(),
    at: Type.Integer(),
    path: Type.String(),
    latitude: Type.Optional(Type.Number()),
    longitude: Type.Optional(Type.Number()),
    stopId: Type.String({ description: '在某一站给 stopId，在移动段给空串' }),
    legSeq: Type.Integer({ description: '移动段的序号；站内为 0' }),
    placeName: Type.String(),
    inferred: Type.Boolean(),
    mediaKind: Type.String({ description: 'image|video' }),
    width: Type.Optional(Type.Integer()),
    height: Type.Optional(Type.Integer()),
  },
  { $id: 'PhotoJourneyFrame' },
);

const TripDetail = Type.Object(
  {
    trip: Type.Ref(TripSummary),
    stops: Type.Array(Type.Ref(Stop)),
    legs: Type.Array(Type.Ref(Leg)),
    frameCount: Type.Integer(),
  },
  { $id: 'PhotoJourneyTripDetail' },
);

const TripsQuery = Type.Object(
  {
    from: Type.Optional(Type.Integer({ description: '起始秒（含）' })),
    to: Type.Optional(Type.Integer({ description: '结束秒（含）' })),
    libraryId: Type.Optional(
      Type.String({
        description:
          '只看照片来自这个库的旅程（自己拍的 + 别人共享给我的都算）；不在可见范围内时返回空列表而不是报错',
      }),
    ),
    minStops: Type.Optional(Type.Integer({ minimum: 1, maximum: 50, default: 2 })),
    crossCity: Type.Optional(Type.Boolean({ description: '只看跨城（起终点市不同或跨度 ≥ 80km）' })),
    sort: Type.Optional(Type.String({ description: 'time（默认，新的在前）| km | photos' })),
    includeHidden: Type.Optional(Type.Boolean({ description: '把用户隐藏的趟也带回来（默认不带）' })),
    cursor: Type.Optional(Type.String()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 100, default: 20 })),
  },
  { $id: 'PhotoJourneyTripsQuery' },
);

const TripList = Type.Object(
  {
    items: Type.Array(Type.Ref(TripSummary)),
    total: Type.Integer({ description: '满足筛选的 Trip 数（折叠前）' }),
    folded: Type.Integer({ description: '被折叠（Stop 不足）的趟数' }),
    hiddenByHome: Type.Integer({ description: '因「屏蔽家所在城市」被隐藏的本地旅程数（未开启屏蔽时为 0）' }),
    nextCursor: Type.Optional(Type.String()),
    generatedAt: Type.Integer(),
  },
  { $id: 'PhotoJourneyTripList' },
);

const FramesQuery = Type.Object(
  {
    from: Type.Optional(Type.Integer({ description: '与列表同一窗口；不传则用全库' })),
    to: Type.Optional(Type.Integer()),
    libraryId: Type.Optional(Type.String()),
    cursor: Type.Optional(Type.String()),
    limit: Type.Optional(Type.Integer({ minimum: 1, maximum: 200, default: 60 })),
    stopId: Type.Optional(Type.String({ description: '只看某一站' })),
  },
  { $id: 'PhotoJourneyFramesQuery' },
);

const FrameList = Type.Object(
  {
    items: Type.Array(Type.Ref(Frame)),
    total: Type.Integer(),
    nextCursor: Type.Optional(Type.String()),
  },
  { $id: 'PhotoJourneyFrameList' },
);

const ErrorResponse = Type.Object(
  {
    error: Type.String(),
    message: Type.Optional(Type.String()),
    code: Type.Optional(Type.String()),
    traceId: Type.Optional(Type.String()),
    details: Type.Optional(Type.Record(Type.String(), Type.Unknown())),
  },
  { $id: 'PhotoJourneyError' },
);

/* ---------- P1：用户纠正 ---------- */

const RenameBody = Type.Object(
  { title: Type.String({ minLength: 1, maxLength: 60, description: '新标题（自行命名，不再由地名拼）' }) },
  { $id: 'PhotoJourneyRenameBody' },
);

const HideBody = Type.Object(
  { hidden: Type.Boolean() },
  { $id: 'PhotoJourneyHideBody' },
);

const MergeBody = Type.Object(
  {
    tripIds: Type.Array(Type.String(), {
      minItems: 2,
      maxItems: 8,
      description: '要并成一趟的 trips.id（老 id 也能传，内部走 alias）',
    }),
    title: Type.Optional(Type.String({ maxLength: 60 })),
    force: Type.Optional(Type.Boolean({ description: '跳过「间隔 ≤ 36h」的合法性校验' })),
  },
  { $id: 'PhotoJourneyMergeBody' },
);

const SplitBody = Type.Object(
  { at: Type.Integer({ description: '拆分时刻（秒）；必须落在两站之间' }) },
  { $id: 'PhotoJourneySplitBody' },
);

const StopRenameBody = Type.Object(
  { name: Type.String({ minLength: 1, maxLength: 40 }) },
  { $id: 'PhotoJourneyStopRenameBody' },
);

const TripOk = Type.Object(
  { ok: Type.Boolean(), trip: Type.Ref(TripSummary) },
  { $id: 'PhotoJourneyTripOk' },
);

const SplitOk = Type.Object(
  { ok: Type.Boolean(), trips: Type.Array(Type.Ref(TripSummary)) },
  { $id: 'PhotoJourneySplitOk' },
);

const StopOk = Type.Object(
  { ok: Type.Boolean(), stop: Type.Ref(Stop) },
  { $id: 'PhotoJourneyStopOk' },
);

const BuildState = Type.Object(
  {
    stamp: Type.String({ description: '库指纹 `照片数:最新拍摄时间`' }),
    tripCount: Type.Integer(),
    builtAt: Type.Integer(),
    built: Type.Boolean({ description: '表里已有可用结果；false 时读接口会退到现算' }),
    lastError: Type.String(),
    droppedTrips: Type.Integer({
      description: '上一次重算里「因为库看不见了（共享被撤销 / 库被删）而消失」的旅程数，给客户端提示用',
    }),
  },
  { $id: 'PhotoJourneyState' },
);

/* ---------- P2：打散（撤销合并 / 普通趟拆分）+ 家城市 ---------- */

const DissolveOk = Type.Object(
  { ok: Type.Boolean(), trips: Type.Array(Type.Ref('PhotoJourneyTripSummary')), mode: Type.String({ description: 'unmerge（撤销合并）| split（普通拆分）' }) },
  { $id: 'PhotoJourneyDissolveOk' },
);

const HomeState = Type.Object(
  {
    configured: Type.Boolean({ description: '是否已经设置过家' }),
    province: Type.String({ description: '省级名；未设置给空串' }),
    city: Type.String({ description: '市级名；未设置给空串' }),
    block: Type.Boolean({ description: '是否屏蔽家所在城市的本地旅程' }),
  },
  { $id: 'PhotoJourneyHome' },
);

const HomeBody = Type.Object(
  {
    province: Type.String({ minLength: 1, maxLength: 40 }),
    city: Type.String({ minLength: 1, maxLength: 40 }),
    block: Type.Optional(Type.Boolean({ description: '缺省 true（首次设置后默认屏蔽）' })),
  },
  { $id: 'PhotoJourneyHomeBody' },
);

const Region = Type.Object(
  { province: Type.String(), cities: Type.Array(Type.String()) },
  { $id: 'PhotoJourneyRegion' },
);

const RegionList = Type.Object(
  { items: Type.Array(Type.Ref(Region)) },
  { $id: 'PhotoJourneyRegionList' },
);

export const PHOTO_JOURNEY_SCHEMAS = [
  Place,
  TripSummary,
  Stop,
  Point,
  Leg,
  Frame,
  TripDetail,
  TripsQuery,
  TripList,
  FramesQuery,
  FrameList,
  ErrorResponse,
  RenameBody,
  HideBody,
  MergeBody,
  SplitBody,
  StopRenameBody,
  TripOk,
  SplitOk,
  StopOk,
  BuildState,
  DissolveOk,
  HomeState,
  HomeBody,
  Region,
  RegionList,
];
