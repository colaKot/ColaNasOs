import 'dart:async';
import 'dart:convert';

import 'package:material_ui/material_ui.dart';
import 'package:flutter/services.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/display_labels.dart';
import '../../core/scan_refresh.dart';
import '../../core/session.dart';
import '../../core/settings_store.dart';
import '../../core/task_poll.dart';
import '../../shell/mobile_frame.dart';
import 'photo_album_dialog.dart';
import 'photo_download.dart';
import 'photo_media.dart';
import 'photo_place_picker.dart';
import 'photo_similar_page.dart';
import 'photo_locate.dart';
import 'photo_viewer_page.dart';
import 'photo_year_view_page.dart';

/// 相册：时间轴 / 相册 / 搜索（一期，一套逻辑 + 两套布局）。
///
/// 宽屏（medium/expanded）：左侧相册栏 + 右侧时间轴网格；
/// 窄屏（compact）：顶部分段切换时间轴与相册。
/// 相册内容视图：由 `PhotoShellPage` 的二级导航决定显示哪一块。
enum PhotoPageView { timeline, album }

/// 筛选面板里的「类型」。
///
/// 服务端 `/photo/filter` 的 conditions 没有媒体类型字段，这一项在客户端按
/// `PhotoItem.mediaKind / liveKind / mime / 宽高比` 过滤，不参与服务端查询，
/// 分页游标仍按全量走。默认 [all]。
enum _PhotoMediaType { all, image, video, live, panorama }

extension _PhotoMediaTypeX on _PhotoMediaType {
  String get labelKey => switch (this) {
    _PhotoMediaType.all => 'photo.filter.typeAll',
    _PhotoMediaType.image => 'photo.filter.typeImage',
    _PhotoMediaType.video => 'photo.filter.typeVideo',
    _PhotoMediaType.live => 'photo.filter.typeLive',
    _PhotoMediaType.panorama => 'photo.filter.typePanorama',
  };
}

class PhotoPage extends StatefulWidget {
  const PhotoPage({
    super.key,
    this.view = PhotoPageView.timeline,
    this.favoriteOnly = false,
    this.todayOnly = false,
    this.initialYear,
    this.initialMonth,
  });

  final PhotoPageView view;

  /// 只看收藏（左侧「收藏」入口）
  final bool favoriteOnly;

  /// 只看今天（左侧「今天」入口）
  final bool todayOnly;

  /// 首屏就缩到某年（年视图下钻回来用）；[initialMonth] 非空再缩到某月
  final int? initialYear;
  final int? initialMonth;

  @override
  State<PhotoPage> createState() => _PhotoPageState();
}

class _PhotoPageState extends State<PhotoPage> {
  static int get _pageSize =>
      SettingsStore.instance.getInt('photo.page.size') ?? 120;

  final _scroll = ScrollController();
  final _searchCtrl = TextEditingController();

  bool _loading = true;
  bool _loadingMore = false;
  String? _error;
  String? _nextCursor;
  String _query = '';

  /// 年份刻度定位后的「上游游标」：列表第一张之前还有更新的照片时非空。
  /// 用户从年份跳进去后往上滚，靠它把更新的照片补回来，而不是卡在那一年。
  String? _prevCursor;
  bool _loadingPrev = false;

  /// 刚跳完年份时锁住顶部回补：否则 jumpTo(0) 会立刻把整段更新的数据拉回来，
  /// 等于又回到「从最新开始」，跳转白做。用户真正往上滚一次后解锁。
  bool _anchorLocked = false;

  /// 自己的库扫描完成但还没取新数据（懒刷新标记）。
  ///
  /// 几万张的导入会连续发多轮 `scan.done`，以前每轮都 `_bootstrap()`，
  /// 网格一直在重建 / 滚动位置被打断。现在只打标记，等用户回到顶部、
  /// 切页回来或手动刷新时再取一次。
  bool _scanDirty = false;

  List<PhotoItem> _items = const [];

  /// 右侧年份刻度选中的年份（null = 全部）
  int? _yearFilter;

  /// 年视图 / 月份下钻传进来的闭区间（null = 不限）；与 _yearFilter 二选一优先
  int? _fromSec;
  int? _toSec;

  /// 交叉筛选条件（人物 / 活动 / 地点 / 收藏）；非空时时间轴改走 /photo/filter
  PhotoSmartRuleConditions? _filter;
  int? _filterTotal;

  /// 筛选面板里的媒体类型；只影响本地展示，不进服务端条件。
  _PhotoMediaType _mediaType = _PhotoMediaType.all;

  /// 生效条件的可读摘要（人物名 / 收藏 / 时间档），横幅直接用
  List<String> _filterSummary = const [];

  /// 当前类型下真正要渲染的照片。其它 index 相关逻辑都走这份列表，
  /// 保证「打开大图 / 长按菜单」拿到的下标与屏幕上一致。
  List<PhotoItem> get _visibleItems {
    if (_mediaType == _PhotoMediaType.all) return _items;
    return _items.where(_matchesMediaType).toList(growable: false);
  }

  bool _matchesMediaType(PhotoItem e) {
    final isVideo = e.mediaKind == 'video';
    // 动图：动态照片（Live / Motion）与 GIF 都算
    final isLive =
        e.liveKind.trim().isNotEmpty || e.mime.toLowerCase() == 'image/gif';
    // 全景：库里没有专门字段，用超宽/超长宽高比近似（≥2.5:1）
    final w = e.width ?? 0;
    final h = e.height ?? 0;
    final isPanorama = w > 0 && h > 0 && (w / h >= 2.5 || h / w >= 2.5);
    return switch (_mediaType) {
      _PhotoMediaType.all => true,
      _PhotoMediaType.video => isVideo,
      _PhotoMediaType.live => isLive,
      _PhotoMediaType.panorama => isPanorama,
      _PhotoMediaType.image => !isVideo && !isLive && !isPanorama,
    };
  }

  /// 当前滚动位置所在的年份（用于刻度高亮，不参与请求）
  int? _visibleYear;

  /// 排序：新→旧（desc）/ 旧→新（asc）
  bool _asc = false;

  /// 缩略图尺寸（缩放 ±）
  double _thumbExtent = 160;

  /// 「定位图片」目标：从别处右键跳过来时高亮这一张，几秒后自动收回
  String? _focusId;
  Timer? _focusTimer;

  /// 多选
  /// 多选：全站统一由 `NasSelectionController` 承载（口径见 nas_ui/selection.dart）
  final NasSelectionController _selection = NasSelectionController();
  bool get _selecting => _selection.active;
  Set<String> get _selected => _selection.ids;

  /// 手机端多选工具条的通道（外壳给的）。桌面端取不到 → 用页面内的 [_selectBar]
  NasBulkController? _bulkCtl;
  bool _bulkSyncScheduled = false;

  /// 搜索框走「混合检索」时的状态（语义标签命中 + offset 分页）
  int? _nextOffset;
  List<String> _hybridTags = const [];
  List<String> _hybridUnmatched = const [];
  bool _hybridDegraded = false;
  String _hybridReason = '';
  int _hybridTotal = 0;

  /// 本地收藏态覆盖：切换后不必整页重拉
  final Map<String, bool> _favOverride = <String, bool>{};
  List<PhotoAlbum> _albums = const [];
  List<PhotoLibraryItem> _libraries = const [];
  PhotoStatsResponse? _stats;

  late final void Function() _unsubScan;

  @override
  void initState() {
    final savedExtent = SettingsStore.instance.getInt('photo.grid.extent');
    if (savedExtent != null) _thumbExtent = savedExtent.toDouble();
    // 年视图下钻：首帧就带上筛选，否则 _bootstrap() 会先拉一遍全量再被覆盖（两次请求）
    final initYear = widget.initialYear;
    if (initYear != null) {
      _yearFilter = initYear;
      _visibleYear = initYear;
      final month = widget.initialMonth;
      if (month != null) {
        final from = DateTime(initYear, month, 1);
        final to = DateTime(initYear, month + 1, 1);
        _fromSec = from.millisecondsSinceEpoch ~/ 1000;
        _toSec = to.millisecondsSinceEpoch ~/ 1000 - 1;
      }
    }
    super.initState();
    _selection.addListener(_onSelectionChanged);
    _unsubScan = listenScanDone(
      'photo',
      _onPhotoScanDone,
      match: _scanBelongsToMe,
    );
    _scroll.addListener(_onScroll);
    PhotoLocator.target.addListener(_onLocateRequest);
    // 首帧就可能已经有请求（从别处点「定位图片」切过来的）：
    // 这时别再拉最新一屏 —— 两次请求会抢同一个列表，锚定结果又被覆盖掉。
    final locateFirst =
        PhotoLocator.pending && !widget.favoriteOnly && !widget.todayOnly;
    if (locateFirst) {
      WidgetsBinding.instance.addPostFrameCallback((_) => _onLocateRequest());
    } else {
      _bootstrap();
    }
  }

  @override
  void dispose() {
    // 多选态是"模式"，页面没了必须收回，否则工具条会挂在别的 tab 上
    _bulkCtl?.hide();
    _selection
      ..removeListener(_onSelectionChanged)
      ..dispose();
    _unsubScan();
    PhotoLocator.target.removeListener(_onLocateRequest);
    _focusTimer?.cancel();
    _scroll.dispose();
    _searchCtrl.dispose();
    super.dispose();
  }

  void _onSelectionChanged() {
    if (mounted) setState(() {});
  }

  /// 「已识别：海边 / 沙滩 · 共 37 张」+「未识别：xx」+ 降级提示。
  ///
  /// 为什么要露这一行：语义搜索如果静默命中 0 条，用户只会觉得"搜索坏了"；
  /// 把「我认出了哪些词」「哪些没认出」「现在是降级状态」摊开，用户才知道下一步该改什么。
  Widget _hybridInfoBar() {
    final scheme = Theme.of(context).colorScheme;
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        0,
        NasTokens.spaceMd,
        NasTokens.spaceXs,
      ),
      child: Wrap(
        spacing: 6,
        runSpacing: 4,
        crossAxisAlignment: WrapCrossAlignment.center,
        children: [
          if (_hybridTags.isNotEmpty) ...[
            Text(
              tr('photo.hybrid.recognized'),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
            for (final tag in _hybridTags.take(5))
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                decoration: BoxDecoration(
                  color: scheme.primary.withValues(alpha: 0.14),
                  borderRadius: BorderRadius.circular(5),
                ),
                child: Text(
                  tag,
                  style: TextStyle(
                    fontSize: NasTokens.fontMicro,
                    color: scheme.primary,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
          ],
          if (_hybridUnmatched.isNotEmpty) ...[
            Text(
              tr('photo.hybrid.unmatched'),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
            for (final word in _hybridUnmatched.take(3))
              Container(
                padding: const EdgeInsets.symmetric(horizontal: 6, vertical: 2),
                decoration: BoxDecoration(
                  // 小标签用亮一档的玻璃色，panelColor 在深色下仍像黑块
                  color: context.nasStyle.chipColor,
                  borderRadius: BorderRadius.circular(5),
                  border: Border.all(color: context.nasStyle.panelBorderColor),
                ),
                child: Text(
                  word,
                  style: const TextStyle(fontSize: NasTokens.fontMicro),
                ),
              ),
          ],
          if (_query.isNotEmpty && !_loading)
            Text(
              tr('photo.hybrid.total', {'count': '$_hybridTotal'}),
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: context.nasTextSecondary,
              ),
            ),
          if (_hybridDegraded)
            Text(
              _hybridReason.isEmpty
                  ? tr('photo.hybrid.degraded')
                  : _hybridReason,
              style: TextStyle(
                fontSize: NasTokens.fontMicro,
                color: scheme.error,
              ),
            ),
        ],
      ),
    );
  }

  MediaUrls get _media => MediaUrls(ApiSession.instance.baseUrl);

  Map<String, String> get _imageHeaders {
    final token = ApiSession.instance.token;
    return token == null ? const {} : {'Authorization': 'Bearer $token'};
  }

  /// 网格 / 封面走服务端缩略图（懒生成 + 文件缓存），避免相册墙直接拉原图
  String _thumbUrl(String path, {int size = 320}) =>
      _media.thumbnail(path, size: size);

  /// 按条目出缩略图：视频要额外带抽帧位置（`at`），否则默认首帧常是黑场
  String _thumbUrlOf(PhotoItem item, {int size = 320}) =>
      _media.thumbnail(item.path, size: size, at: posterSeekOf(item));

  bool get _hasMore => _nextCursor != null || _nextOffset != null;

  /// 是否处于「独立结果集」：搜索 / 交叉筛选。
  ///
  /// 这两种状态下列表不是时间轴的一段，不能补上游、不能因为扫描从头重拉，
  /// 否则用户刚搜出来的结果会被整页时间轴顶掉（2026-12-13 反馈：
  /// 搜「泳池」后拖一下滚动条，结果没了、又回到第一页全量时间轴）。
  bool get _isResultSet => _query.isNotEmpty || _filter != null;

  void _onScroll() {
    _updateVisibleYear();
    if (!_scroll.hasClients || _loading || _loadingMore || _loadingPrev) return;
    final pos = _scroll.position;
    // 用户往上滚过一次就解锁：之后回到顶部才允许补更新的照片
    if (pos.pixels > 8) _anchorLocked = false;
    if (_isResultSet) {
      // 搜索结果 / 筛选结果：只在底部续页，绝不回顶重拉、绝不补时间轴上游
      if (_hasMore && pos.pixels >= pos.maxScrollExtent - 2400) {
        _loadTimeline(more: true);
      }
      return;
    }
    // 回到顶部：把扫描攒下的新照片取一次（正在看中间时不打断）
    if (_scanDirty && pos.pixels <= 8) {
      _flushScanDirty();
      return;
    }
    if (_prevCursor != null && !_anchorLocked && pos.pixels <= 600) {
      _loadNewer();
      return;
    }
    if (!_hasMore) return;
    if (pos.pixels >= pos.maxScrollExtent - 2400) {
      _loadTimeline(more: true);
    }
  }

  /// `scan.done` 是全局广播：只有事件里的库属于当前账号才响应。
  ///
  /// 别人的库在导入几万张照片时，事件里带的是**别人的 libraryId**，
  /// 这边的来源列表里没有它，直接忽略 —— 不该跟着一起重载。
  bool _scanBelongsToMe(Map<String, dynamic> data) {
    final id = '${data['libraryId'] ?? ''}';
    if (id.isEmpty) return false;
    // 来源列表还没拉回来时先不响应：首屏本来就在取最新数据
    if (_libraries.isEmpty) return false;
    return _libraries.any((l) => l.id == id);
  }

  /// 自己的库扫完了：只打脏标记，不立刻整页重拉。
  ///
  /// 几万张的导入会连续发多轮事件，以前每轮 `_bootstrap()` 都会重建网格、
  /// 打断滚动。现在等用户回到顶部 / 切页回来 / 手动刷新时取一次。
  void _onPhotoScanDone() {
    if (!mounted) return;
    _scanDirty = true;
  }

  Future<void> _flushScanDirty() async {
    if (!_scanDirty || !mounted) return;
    _scanDirty = false;
    await _bootstrap();
  }

  /// 列表项 → 时间轴游标。格式必须与服务端 `encodeCursor` 一致：
  /// base64url("takenAt|id")，否则服务端按 invalid cursor 直接 400。
  String _cursorOf(PhotoItem item) =>
      base64Url.encode(utf8.encode('${item.takenAt}|${item.id}'));

  /// 网格列数（与 build 里 SliverGridDelegateWithFixedCrossAxisCount 同步）。
  int _gridCols(BuildContext context) {
    if (isCompactWidth(context)) return 3;
    return (6 * 160 / _thumbExtent).round().clamp(2, 12);
  }

  /// 往「更新」的方向补一页：年份定位后向上滚到顶时调用。
  ///
  /// asc + 上游游标拿回来的是升序（旧→新），反转后接在头部才与 desc 列表一致。
  Future<void> _loadNewer() async {
    // 搜索 / 筛选结果是独立集合，没有「上游」这个概念
    if (_isResultSet) return;
    final cursor = _prevCursor;
    if (cursor == null || _loadingPrev) return;
    setState(() => _loadingPrev = true);
    try {
      final res = await ApiSession.instance.client.photoTimeline(
        limit: _pageSize,
        cursor: cursor,
        order: 'asc',
      );
      if (!mounted) return;
      if (res.items.isEmpty) {
        setState(() {
          _prevCursor = null;
          _loadingPrev = false;
        });
        return;
      }
      final added = res.items.length;
      final before = _scroll.hasClients ? _scroll.position.pixels : 0.0;
      setState(() {
        _items = [...res.items.reversed, ..._items];
        _prevCursor = added < _pageSize ? null : _cursorOf(res.items.last);
        _loadingPrev = false;
      });
      _compensateScrollAfterPrepend(added, before);
    } catch (_) {
      if (!mounted) return;
      setState(() => _loadingPrev = false);
    }
  }

  /// 头部插入后把滚动位置补回同样的高度，否则画面会整体往下跳。
  ///
  /// 只补整数行，且补的行数按实际列数算 —— 网格按 index 填充，插进
  /// `cols` 的整数倍时每一项的列位置不变，视觉上才是「原地长出来」。
  void _compensateScrollAfterPrepend(int added, double before) {
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted || !_scroll.hasClients) return;
      final cols = _gridCols(context);
      final rows = (added / cols).ceil();
      final rowH = _thumbExtent + NasTokens.spaceXs;
      final target = (before + rows * rowH).clamp(
        0.0,
        _scroll.position.maxScrollExtent,
      );
      _scroll.jumpTo(target);
    });
  }

  /// 右侧年份刻度：**定位**到该年，而不是把时间轴过滤成那一年。
  ///
  /// 之前的实现是 `_yearFilter = year`，请求只回那一年的照片，用户点完就
  /// 卡死在一年里上下都动不了。现在改成用时间轴游标做锚点：从该年年末
  /// 开始往回加载一页，向下能继续滚到更早年份，向上滚到顶再补更新的。
  Future<void> _jumpToYear(int year) async {
    // 该年最后一天 23:59:59 / 该年开始前一秒（本地时区）：倒序从年末往回、
    // 正序从年初往后，两种排序都能把「这一年」作为第一页的起点。
    final anchorSec = _asc
        ? DateTime(year).millisecondsSinceEpoch ~/ 1000 - 1
        : DateTime(year + 1, 1, 1).millisecondsSinceEpoch ~/ 1000 - 1;
    // id 用 '!'：比任何 base64url 字符都小，保证边界这一秒的照片不被截掉。
    final cursor = base64Url.encode(utf8.encode('$anchorSec|!'));

    setState(() {
      // 定位是时间轴行为：显式退出搜索，别留下「搜索框有词、列表却是年份」的矛盾
      _query = '';
      _searchCtrl.clear();
      _yearFilter = null;
      _fromSec = null;
      _toSec = null;
      _items = const [];
      _nextCursor = null;
      _prevCursor = null;
      _anchorLocked = true;
      _visibleYear = year;
      _loading = true;
      _error = null;
    });
    _resetHybrid();
    if (_scroll.hasClients) _scroll.jumpTo(0);
    try {
      final res = await ApiSession.instance.client.photoTimeline(
        limit: _pageSize,
        cursor: cursor,
        order: _asc ? 'asc' : 'desc',
      );
      if (!mounted) return;
      setState(() {
        _items = res.items;
        _nextCursor = res.nextCursor;
        // 正序列表的「上游」是更早的照片，往下滚已经能到，不需要顶部回补
        _prevCursor = _asc || res.items.isEmpty
            ? null
            : _cursorOf(res.items.first);
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  /// 别处点了「定位图片」：外壳已经切到时间轴，这里负责把这张照片摆到眼前。
  void _onLocateRequest() {
    final t = PhotoLocator.target.value;
    if (t == null) return;
    // 收藏 / 今天这两个 tab 各自是一个 PhotoPage：目标可能不在这份列表里，
    // 让给真正的时间轴 tab 处理，不消费这条请求。
    if (widget.favoriteOnly || widget.todayOnly) return;
    if (t.seq <= PhotoLocator.handledSeq) return;
    PhotoLocator.handledSeq = t.seq;
    unawaited(_locatePhoto(t));
  }

  /// 清掉所有会把目标过滤掉的条件，再锚定到这张照片的那一秒。
  ///
  /// 用「takenAt + 1 秒」当游标（id 用 `!`，比任何 id 都小）：
  /// 倒序游标语义是「取比它更旧的照片」，这样目标本身一定在第一批里。
  Future<void> _locatePhoto(PhotoLocateTarget t) async {
    if (!mounted) return;
    final existing = _visibleItems.indexWhere((e) => e.id == t.id);
    if (existing >= 0) {
      _focusAt(existing);
      return;
    }
    _resetHybrid();
    setState(() {
      _query = '';
      _searchCtrl.clear();
      _yearFilter = null;
      _fromSec = null;
      _toSec = null;
      _filter = null;
      _filterSummary = const [];
      _filterTotal = null;
      _items = const [];
      _nextCursor = null;
      _prevCursor = null;
      _anchorLocked = true;
      _loading = true;
      _error = null;
      _focusId = t.id;
    });
    if (_scroll.hasClients) _scroll.jumpTo(0);
    final cursor = base64Url.encode(utf8.encode('${t.takenAt + 1}|!'));
    try {
      final res = await ApiSession.instance.client.photoTimeline(
        limit: _pageSize,
        cursor: cursor,
        order: 'desc',
      );
      if (!mounted) return;
      setState(() {
        _items = res.items;
        _nextCursor = res.nextCursor;
        _prevCursor = res.items.isEmpty ? null : _cursorOf(res.items.first);
        _loading = false;
      });
      var idx = _visibleItems.indexWhere((e) => e.id == t.id);
      // 同一秒连拍几十张时目标可能落在后面几页：有界地补几页，别无限翻
      var pages = 0;
      while (idx < 0 && _nextCursor != null && pages < 3 && mounted) {
        pages += 1;
        await _loadTimeline(more: true);
        if (!mounted) return;
        idx = _visibleItems.indexWhere((e) => e.id == t.id);
      }
      if (idx < 0) {
        // 找不到（被删 / 时间不可见）：保留锚点位置，只弹一条提示
        if (mounted) {
          NasSnack.show(context, tr('photo.locate.failed'));
        }
        return;
      }
      _focusAt(idx);
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  /// 滚到第 [index] 张并高亮 4 秒（网格是等宽方格，按行列算偏移即可，
  /// 不依赖目标是否已被 GridView 构建出来）。
  void _focusAt(int index) {
    if (!mounted || index < 0) return;
    final items = _visibleItems;
    if (index >= items.length) return;
    setState(() => _focusId = items[index].id);
    if (_scroll.hasClients) {
      final width =
          MediaQuery.sizeOf(context).width -
          _railWidth(context) -
          NasTokens.spaceSm * 2;
      final cell = _thumbExtent + NasTokens.spaceXs;
      final cols = (width / cell).floor().clamp(1, 50);
      final row = index ~/ cols;
      final target = (row * cell).clamp(0.0, _scroll.position.maxScrollExtent);
      unawaited(
        _scroll.animateTo(
          target,
          duration: const Duration(milliseconds: 260),
          curve: Curves.easeOutCubic,
        ),
      );
    }
    _focusTimer?.cancel();
    _focusTimer = Timer(const Duration(seconds: 4), () {
      if (mounted) setState(() => _focusId = null);
    });
  }

  /// 右侧年份刻度的宽度。手机端不显示（入口改成「照片」tab 的浮动胶囊「年份」），
  /// 否则 64px 会吃掉 390 宽屏幕的 1/6。
  /// 右侧年份刻度只在时间轴出现；搜索 / 筛选时列表是独立结果集，
  /// 年份刻度既定位不了结果、拖一下还会把结果顶掉，直接收起来。
  double _railWidth(BuildContext context) =>
      isCompactWidth(context) || _isResultSet ? 0 : 64;

  /// 按网格几何估算当前可见的第一张照片，取其年份做刻度联动
  void _updateVisibleYear() {
    if (!mounted || !_scroll.hasClients) return;
    // 类型筛选后网格里是 _visibleItems，刻度必须按同一份列表算，
    // 否则滚动位置和年份会对不上。
    final items = _visibleItems;
    if (items.isEmpty) return;
    final width =
        MediaQuery.sizeOf(context).width -
        _railWidth(context) -
        NasTokens.spaceSm * 2;
    final cell = _thumbExtent + NasTokens.spaceXs;
    final cols = (width / cell).floor().clamp(1, 50);
    final pos = _scroll.position;
    final row = ((pos.pixels + pos.viewportDimension * 0.08) / cell).floor();
    final index = (row * cols).clamp(0, items.length - 1);
    final year = DateTime.fromMillisecondsSinceEpoch(
      items[index].takenAt * 1000,
    ).year;
    if (year != _visibleYear) {
      setState(() => _visibleYear = year);
    }
  }

  /// 首屏请求互斥：滚动 / 扫描事件很容易在几百毫秒内连触发几次，
  /// 并发 bootstrap 会互相覆盖列表（表现为「页面一直在刷新」）。
  bool _booting = false;

  Future<void> _bootstrap() async {
    if (_booting) return;
    _booting = true;
    // 搜索 / 筛选态下 _items 是独立结果集：这里只刷新统计、相册、来源，
    // **不能**把 _items 换成最新一段全量时间轴 —— 那正是「搜索一下滚动、
    // 结果全没了又回到第一页」的原因。
    final keepItems = _isResultSet;
    setState(() {
      _loading = !keepItems;
      _error = null;
      // 这次就是去取最新数据，攒下的扫描标记可以清了
      _scanDirty = false;
    });
    try {
      final client = ApiSession.instance.client;
      // 四个请求互不依赖，逐个 await 会让 —— 首屏要等 4 个 RTT 才出第一张图。
      // 先一起发出去，再用 Future.wait 等齐：任何一个失败都在这里统一抛出，
      // 不会留下「没 await 的 future 抛未捕获异常」。
      final fTimeline = keepItems
          ? null
          : widget.favoriteOnly
          ? client.photoTimeline(favorite: true, limit: _pageSize)
          : client.photoTimeline(limit: _pageSize);
      final fAlbums = client.photoAlbumList();
      final fStats = client.photoStats();
      final fLibraries = client.photoLibraryList();
      // 时间轴也必须并入同一个 Future.wait：它在回调里才 await 的话，
      // 其余请求先失败时会留下「未被监听的失败 future」→ 未捕获异步异常。
      final results = await Future.wait<dynamic>([
        ?fTimeline,
        fAlbums,
        fStats,
        fLibraries,
      ]);
      final offset = fTimeline == null ? 0 : 1;
      final timeline = fTimeline == null ? null : results[0] as PhotoTimelineResponse;
      final albums = results[offset] as PhotoAlbumListResponse;
      final stats = results[offset + 1] as PhotoStatsResponse;
      final libraries = results[offset + 2] as PhotoLibraryListResponse;
      if (!mounted) return;
      setState(() {
        if (timeline != null) {
          _items = timeline.items;
          _nextCursor = timeline.nextCursor;
          // 首屏就是最新的一页，前面没有更新的数据
          _prevCursor = null;
          _anchorLocked = false;
        }
        _albums = albums.items;
        _stats = stats;
        _libraries = libraries.items;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    } finally {
      _booting = false;
    }
  }

  /// 搜索框混合检索：语义（场景/活动/OCR/路径）+ 相关度排序 + offset 分页。
  ///
  /// 这是「AI 搜索不好用」的修复点：以前搜索走 `/photo/search` 的 `rel_path like`，
  /// 联想 chip 显示「场景 · 海边 (37)」，点进去却是 0 条 —— 因为文件名里没有"海边"。
  Future<void> _loadHybrid({bool more = false}) async {
    setState(() {
      if (more) {
        _loadingMore = true;
      } else {
        _loading = true;
        _error = null;
        _nextOffset = 0;
      }
    });
    try {
      final res = await ApiSession.instance.client.photoSearchHybrid(
        q: _query,
        offset: more ? (_nextOffset ?? 0) : 0,
        limit: _pageSize,
      );
      if (!mounted) return;
      setState(() {
        _items = more ? [..._items, ...res.items] : res.items;
        _nextOffset = res.nextOffset;
        _nextCursor = null;
        // 结果是独立集合：清掉时间轴锚点，避免滚到顶部时把「更新的照片」拼进来
        if (!more) {
          _prevCursor = null;
          _anchorLocked = false;
        }
        _hybridTags = res.tags;
        _hybridUnmatched = res.unmatched;
        _hybridDegraded = res.degraded;
        _hybridReason = res.reason;
        _hybridTotal = res.total;
        _loading = false;
        _loadingMore = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
        _loadingMore = false;
      });
    }
  }

  /// 清空检索态（退回时间轴）
  void _resetHybrid() {
    _nextOffset = null;
    _hybridTags = const [];
    _hybridUnmatched = const [];
    _hybridDegraded = false;
    _hybridReason = '';
    _hybridTotal = 0;
  }

  Future<void> _loadTimeline({bool more = false}) async {
    // 搜索框有内容且不在「收藏/今天/按年」这几种特殊视图时，用混合检索
    if (_query.isNotEmpty &&
        !widget.favoriteOnly &&
        !widget.todayOnly &&
        _yearFilter == null &&
        _fromSec == null &&
        _filter == null) {
      await _loadHybrid(more: more);
      return;
    }
    _resetHybrid();
    if (more && (_loadingMore || _nextCursor == null)) return;
    if (!mounted) return;
    setState(() {
      if (more) {
        _loadingMore = true;
      } else {
        _loading = true;
        _error = null;
        // 重新开始一屏：年份定位留的上游游标不能再用，否则一滚到顶
        // 就会把上一份数据（可能是别的筛选条件）拼回来
        _prevCursor = null;
        _anchorLocked = false;
      }
    });
    try {
      final filter = _filter;
      if (filter != null) {
        // 交叉筛选：条件走服务端同一套判据；年份刻度若选着，就把时间窗叠上去
        final res = await ApiSession.instance.client.photoFilter(
          body: PhotoFilterBody(
            conditions: PhotoSmartRuleConditions(
              scene: filter.scene,
              activity: filter.activity,
              faceClusterId: filter.faceClusterId,
              place: filter.place,
              favorite: widget.favoriteOnly ? true : filter.favorite,
              from: _fromSec ?? filter.from,
              to: _toSec ?? filter.to,
            ),
            q: _query.isEmpty ? null : _query,
            order: _asc ? 'asc' : 'desc',
            cursor: more ? _nextCursor : null,
            limit: _pageSize,
          ),
        );
        if (!mounted) return;
        setState(() {
          _items = more ? [..._items, ...res.items] : res.items;
          _nextCursor = res.nextCursor;
          if (res.total != null) _filterTotal = res.total;
          _loading = false;
          _loadingMore = false;
        });
        return;
      }
      final year = _yearFilter;
      final order = _asc ? 'asc' : 'desc';
      final todayStart = DateTime.now();
      final dayStart =
          DateTime(
            todayStart.year,
            todayStart.month,
            todayStart.day,
          ).millisecondsSinceEpoch ~/
          1000;
      // 年份 / 月份过滤必须是闭区间：此前只传 from，选 2022 年会一直串到今年
      final rangeFrom =
          _fromSec ??
          (year == null ? null : DateTime(year).millisecondsSinceEpoch ~/ 1000);
      final rangeTo =
          _toSec ??
          (year == null
              ? null
              : DateTime(year + 1).millisecondsSinceEpoch ~/ 1000 - 1);
      final res = rangeFrom != null
          ? await ApiSession.instance.client.photoSearch(
              from: rangeFrom,
              to: rangeTo,
              order: order,
              cursor: more ? _nextCursor : null,
              limit: _pageSize,
            )
          : widget.todayOnly
          ? await ApiSession.instance.client.photoSearch(
              from: dayStart,
              order: order,
              cursor: more ? _nextCursor : null,
              limit: _pageSize,
            )
          : _query.isEmpty || widget.favoriteOnly
          ? await ApiSession.instance.client.photoTimeline(
              favorite: widget.favoriteOnly ? true : null,
              order: order,
              cursor: more ? _nextCursor : null,
              limit: _pageSize,
            )
          : await ApiSession.instance.client.photoSearch(
              order: order,
              q: _query,
              cursor: more ? _nextCursor : null,
              limit: _pageSize,
            );
      if (!mounted) return;
      setState(() {
        _items = more ? [..._items, ...res.items] : res.items;
        _nextCursor = res.nextCursor;
        _loading = false;
        _loadingMore = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
        _loadingMore = false;
      });
    }
  }

  /// 扫描：入队后立刻返回，进度靠轮询。
  ///
  /// 直接 await 同步的 `/photo/scan` 会，而它要等整个库扫完才返回 ——
  /// 数万张照片必然超过传输层的 30 s 超时，用户看到的是「扫描失败」，
  /// 服务端其实还在跑，于是再点一次（越点越乱）。
  Future<void> _scan() async {
    final messenger = ScaffoldMessenger.of(context);
    try {
      final queued = await ApiSession.instance.client.photoScanTask(
        body: const PhotoScanBody(),
      );
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.scanQueued'));

      final task = await waitTask(queued.taskId);
      if (!mounted) return;
      if (task == null) {
        NasSnack.showOn(messenger, tr('photo.scanTimeout'));
        return;
      }
      if ('${task['state']}' != 'done') {
        NasSnack.showOn(
          messenger,
          errorMessageOf(task['error'] ?? task['state']),
        );
        return;
      }
      await _bootstrap();
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.scanFinished'));
    } catch (e) {
      NasSnack.showOn(messenger, tr('common.scanFailed', {'error': '$e'}));
    }
  }

  /// 清理「索引有、磁盘无」的照片（服务端默认不删，需显式 prune）
  ///
  /// 扫描改异步后不再有「本次发现多少张缺失」这个数，所以确认文案不带数量；
  /// 清理本身也走任务队列（大库 prune 要遍历整表，同步会撞 30s 超时）。
  Future<void> _pruneMissing() async {
    if (!mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('ui.photo.048')),
        content: Text(tr('photo.pruneConfirmNoCount')),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('common.clean')),
          ),
        ],
      ),
    );
    if (ok != true || !mounted) return;
    try {
      final queued = await ApiSession.instance.client.photoScanTask(
        body: const PhotoScanBody(prune: true),
      );
      final task = await waitTask(queued.taskId);
      if (!mounted) return;
      if (task == null) {
        NasSnack.showOn(messenger, tr('photo.scanTimeout'));
        return;
      }
      if ('${task['state']}' != 'done') {
        NasSnack.showOn(
          messenger,
          errorMessageOf(task['error'] ?? task['state']),
        );
        return;
      }
      await _bootstrap();
      if (!mounted) return;
      NasSnack.showOn(messenger, tr('photo.scanFinished'));
    } catch (e) {
      NasSnack.showOn(messenger, tr('common.cleanupFailed', {'error': '$e'}));
    }
  }

  /// 新建相册：名称 + 可选封面 + 可选自动收录规则。
  ///
  /// `seedItems` 是从「多选 → 加入相册 → 新建」带过来的照片，会一起进相册，
  /// 同时作为封面候选（挑其中一张）。
  Future<PhotoAlbum?> _createAlbum({
    List<PhotoItem> seedItems = const [],
  }) async {
    final draft = await showAlbumDialog(context, coverCandidates: seedItems);
    if (draft == null || !mounted) return null;
    try {
      final created = await ApiSession.instance.client.photoAlbumCreate(
        body: PhotoAlbumCreateBody(
          name: draft.name,
          itemIds: seedItems.isEmpty
              ? null
              : seedItems.map((e) => e.id).toList(),
          coverItemId: draft.coverItemId,
          rules: draft.rules.isEmpty ? null : draft.rules,
        ),
      );
      if (!mounted) return created;
      await _refreshAlbums();
      return created;
    } catch (e) {
      if (!mounted) return null;
      NasSnack.show(context, tr('common.createFailed', {'error': '$e'}));
      return null;
    }
  }

  /// 编辑相册：改名 / 封面 / 规则。规则改动后服务端会立刻回填命中的照片。
  Future<void> _editAlbum(PhotoAlbum album) async {
    // 封面候选取自相册现有成员（服务端只接受成员当封面）
    final members = <PhotoItem>[];
    try {
      final res = await ApiSession.instance.client.photoAlbumItems(
        albumId: album.id,
        limit: 60,
      );
      members.addAll(res.items);
    } catch (_) {
      /* 拉不到成员就只改名字和规则 */
    }
    if (!mounted) return;
    final draft = await showAlbumDialog(
      context,
      album: album,
      coverCandidates: members,
    );
    if (draft == null || !mounted) return;
    try {
      await ApiSession.instance.client.photoAlbumUpdate(
        body: PhotoAlbumUpdateBody(
          albumId: album.id,
          name: draft.name,
          description: draft.description,
          coverItemId: draft.coverItemId,
          rules: draft.rules,
        ),
      );
      if (!mounted) return;
      await _refreshAlbums();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('common.saveFailed', {'error': '$e'}));
    }
  }

  Future<void> _refreshAlbums() async {
    final res = await ApiSession.instance.client.photoAlbumList();
    if (!mounted) return;
    setState(() => _albums = res.items);
  }

  Future<void> _deleteAlbum(PhotoAlbum album) async {
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(tr('ui.photo.052')),
        content: Text(tr('photo.deleteConfirm', {'name': album.name})),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx, false),
            child: Text(tr('common.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, true),
            child: Text(tr('common.delete')),
          ),
        ],
      ),
    );
    if (ok != true) return;
    try {
      await ApiSession.instance.client.photoAlbumDelete(
        body: PhotoAlbumDeleteBody(albumId: album.id),
      );
      await _refreshAlbums();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('common.deleteFailed', {'error': '$e'}));
    }
  }

  /// 编辑相册：名称 + 一句简介（封面在相册详情里长按照片设置）

  /// 手排顺序：与相邻相册交换 sortOrder。
  /// 两边的 sortOrder 可能相同（都还是默认 0），所以按「索引 × 10」重排一次再交换，
  /// 否则互换同一个值等于没动。
  Future<void> _moveAlbum(PhotoAlbum album, int delta) async {
    final index = _albums.indexWhere((a) => a.id == album.id);
    final target = index + delta;
    if (index < 0 || target < 0 || target >= _albums.length) return;
    final next = <PhotoAlbum>[..._albums];
    final moved = next.removeAt(index);
    next.insert(target, moved);
    try {
      for (var i = 0; i < next.length; i += 1) {
        await ApiSession.instance.client.photoAlbumUpdate(
          body: PhotoAlbumUpdateBody(
            albumId: next[i].id,
            sortOrder: (i + 1) * 10,
          ),
        );
      }
      await _refreshAlbums();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('common.saveFailed', {'error': '$e'}));
    }
  }

  bool _isFavorite(PhotoItem item) => _favOverride[item.id] ?? item.favorite;

  Future<void> _toggleFavorite(PhotoItem item) async {
    final next = !_isFavorite(item);
    setState(() => _favOverride[item.id] = next);
    try {
      await ApiSession.instance.client.photoFavoriteSet(
        body: PhotoFavoriteBody(ids: [item.id], favorite: next),
      );
      // 收藏页取消收藏后该项应从列表消失
      if (widget.favoriteOnly && !next) {
        if (!mounted) return;
        setState(() => _items = _items.where((e) => e.id != item.id).toList());
      }
    } catch (e) {
      if (!mounted) return;
      setState(() => _favOverride[item.id] = !next);
      NasSnack.show(context, e.toString());
    }
  }

  Future<void> _batchFavorite(bool favorite) async {
    if (_selected.isEmpty) return;
    final ids = _selected.toList();
    setState(() {
      for (final id in ids) {
        _favOverride[id] = favorite;
      }
    });
    _selection.exit();
    try {
      await ApiSession.instance.client.photoFavoriteSet(
        body: PhotoFavoriteBody(ids: ids, favorite: favorite),
      );
      if (widget.favoriteOnly) await _loadTimeline();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, e.toString());
    }
  }

  Future<void> _deleteSelected() async {
    if (_selected.isEmpty) return;
    final ids = _selected.toList();
    var toTrash = false;
    final ok = await showDialog<bool>(
      context: context,
      builder: (ctx) => StatefulBuilder(
        builder: (ctx, setLocal) => AlertDialog(
          title: Text(tr('photo.delete.title')),
          content: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(tr('photo.delete.confirm', {'count': '${ids.length}'})),
              const SizedBox(height: 8),
              CheckboxListTile(
                contentPadding: EdgeInsets.zero,
                title: Text(tr('photo.delete.toTrash')),
                subtitle: Text(
                  tr('photo.delete.permanentHint'),
                  style: const TextStyle(fontSize: 11),
                ),
                value: toTrash,
                onChanged: (v) => setLocal(() => toTrash = v ?? false),
              ),
            ],
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx, false),
              child: Text(tr('common.cancel')),
            ),
            FilledButton(
              onPressed: () => Navigator.pop(ctx, true),
              child: Text(tr('common.delete')),
            ),
          ],
        ),
      ),
    );
    if (ok != true) return;
    if (!mounted) return;
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await ApiSession.instance.client.photoDelete(
        body: PhotoDeleteBody(ids: ids, toTrash: toTrash),
      );
      if (!mounted) return;
      _selection.exit();
      await _loadTimeline();
      NasSnack.showOn(
        messenger,
        tr('photo.delete.done', {'count': '${res.count}'}),
      );
    } catch (e) {
      NasSnack.showOn(messenger, tr('photo.delete.failed', {'error': '$e'}));
    }
  }

  /// 多选 → 加入相册。没有相册时也能现场新建（列表末尾有入口）。
  Future<void> _addSelectedToAlbum() async {
    final selectedItems = _visibleItems
        .where((p) => _selected.contains(p.id))
        .toList(growable: false);
    if (selectedItems.isEmpty) return;

    final List<PhotoAlbum> albums;
    try {
      albums = (await ApiSession.instance.client.photoAlbumList()).items;
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, e.toString());
      return;
    }
    if (!mounted) return;

    final picked = await showAlbumPicker(context, albums: albums);
    if (picked == null || !mounted) return;

    if (picked == kAlbumPickerCreate) {
      // 新建：把选中的这些照片直接带进去，建完就不用再点一次加入
      final created = await _createAlbum(seedItems: selectedItems);
      if (created == null || !mounted) return;
      _selection.exit();
      NasSnack.show(
        context,
        tr('photo.album.added', {'n': '${selectedItems.length}'}),
      );
      return;
    }

    try {
      await ApiSession.instance.client.photoAlbumAdd(
        body: PhotoAlbumMembersBody(
          albumId: picked,
          itemIds: selectedItems.map((e) => e.id).toList(),
        ),
      );
      if (!mounted) return;
      _selection.exit();
      await _refreshAlbums();
      if (!mounted) return;
      NasSnack.show(
        context,
        tr('photo.album.added', {'n': '${selectedItems.length}'}),
      );
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, e.toString());
    }
  }

  Widget _selectBar() {
    final ids = _visibleItems.map((p) => p.id);
    final any = _selected.isNotEmpty;
    return NasSelectionFloatingBar(
      title: tr('photo.timeline.selected')
          .replaceAll('{n}', '${_selected.length}'),
      allSelected: _selection.allSelected(ids),
      onToggleAll: () => _selection.toggleAll(ids),
      onClose: _selection.exit,
      actions: [
        NasSelectionAction(
          label: tr('photo.similar.title'),
          icon: Icons.image_search,
          enabled: _selected.length == 1,
          onPressed: _similarFromSelection,
        ),
        NasSelectionAction(
          label: tr('photo.timeline.batchFavorite'),
          icon: Icons.favorite_border,
          enabled: any,
          onPressed: () => _batchFavorite(true),
        ),
        NasSelectionAction(
          label: tr('photo.album.addTo'),
          icon: Icons.photo_album_outlined,
          enabled: any,
          onPressed: _addSelectedToAlbum,
        ),
        NasSelectionAction(
          label: tr('common.delete'),
          icon: Icons.delete_outline,
          enabled: any,
          danger: true,
          onPressed: _deleteSelected,
        ),
      ],
    );
  }

  Future<void> _openViewer(int index) async {
    final visible = _visibleItems;
    if (visible.isEmpty) return;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => PhotoViewerPage(items: visible, initialIndex: index),
      ),
    );
  }

  /// 以图搜图：拿选中的这一张做 CLIP 余弦检索，结果弹窗里点开大图。
  Future<void> _similarFromSelection() async {
    if (_selected.length != 1) return;
    final id = _selected.first;
    final messenger = ScaffoldMessenger.of(context);
    try {
      final res = await ApiSession.instance.client.photoSimilar(
        id: id,
        limit: 60,
      );
      if (!mounted) return;
      if (res.items.isEmpty) {
        NasSnack.showOn(messenger, tr('photo.similar.empty'));
        return;
      }
      await showDialog<void>(
        context: context,
        builder: (ctx) => AlertDialog(
          title: Text(tr('photo.similar.title')),
          content: SizedBox(
            width: 720,
            height: 480,
            child: GridView.builder(
              gridDelegate: const SliverGridDelegateWithMaxCrossAxisExtent(
                maxCrossAxisExtent: 160,
                mainAxisSpacing: NasTokens.spaceXs,
                crossAxisSpacing: NasTokens.spaceXs,
              ),
              itemCount: res.items.length,
              itemBuilder: (c, i) {
                final p = res.items[i];
                return InkWell(
                  onTap: () {
                    Navigator.pop(ctx);
                    _previewPath(p.path);
                  },
                  child: ClipRRect(
                    borderRadius: BorderRadius.circular(NasTokens.radiusSm),
                    child: NasCoverImage(
                      url: _thumbUrl(p.path),
                      headers: _imageHeaders,
                      cacheWidth: 320,
                      icon: Icons.photo_outlined,
                    ),
                  ),
                );
              },
            ),
          ),
          actions: [
            TextButton(
              onPressed: () => Navigator.pop(ctx),
              child: Text(tr('common.close')),
            ),
          ],
        ),
      );
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(messenger, '$e');
    }
  }

  /// 弹窗里点开大图：走原图下载（inline），不额外申请播放令牌。
  void _previewPath(String path) {
    Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => Scaffold(
          appBar: AppBar(title: Text(path.split('/').last)),
          body: InteractiveViewer(
            maxScale: 6,
            child: Center(
              child: NasCoverImage(
                url: _media.file(path),
                headers: _imageHeaders,
                cacheWidth: 2000,
                icon: Icons.broken_image_outlined,
              ),
            ),
          ),
        ),
      ),
    );
  }

  /// 把当前多选状态报给手机端外壳（桌面端没有这个通道，取到 null 就什么也不做）。
  ///
  /// 为什么在 build 之后同步而不是在每个 setState 点手写一次：选中的照片会被
  /// 滚动 / 收藏 / 删除等十来个地方改，逐个补必然漏；这里按「build 后对一次账」，
  /// 用 [NasBulkSpec.signature] 去重，内容没变就不会触发外壳重建。
  void _scheduleBulkSync() {
    if (_bulkSyncScheduled) return;
    _bulkSyncScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _bulkSyncScheduled = false;
      if (!mounted) return;
      final ctl = NasBulkScope.maybeOf(context);
      _bulkCtl = ctl;
      if (ctl == null) return;
      if (!_selecting) {
        ctl.hide();
        return;
      }
      final single = _selected.length == 1;
      final any = _selected.isNotEmpty;
      ctl.show(
        NasBulkSpec(
          title: tr('photo.timeline.selected')
              .replaceAll('{n}', '${_selected.length}'),
          onClose: _selection.exit,
          actions: [
            NasBulkAction(
              icon: Icons.image_search,
              tooltip: tr('photo.similar.title'),
              enabled: single,
              onPressed: _similarFromSelection,
            ),
            NasBulkAction(
              icon: Icons.favorite_border,
              tooltip: tr('photo.timeline.batchFavorite'),
              enabled: any,
              onPressed: () => _batchFavorite(true),
            ),
            NasBulkAction(
              icon: Icons.photo_album_outlined,
              tooltip: tr('photo.album.addTo'),
              enabled: any,
              onPressed: _addSelectedToAlbum,
            ),
            NasBulkAction(
              icon: Icons.delete_outline,
              tooltip: tr('common.delete'),
              enabled: any,
              onPressed: _deleteSelected,
            ),
          ],
        ),
      );
    });
  }

  @override
  Widget build(BuildContext context) {
    _scheduleBulkSync();
    // 相册已独立成二级导航入口：时间轴页不再出现相册列表（宽屏/窄屏都不出现）
    if (widget.view == PhotoPageView.album) return _albumPane();
    return Row(
      children: [
        Expanded(child: _timelinePane()),
        if (_railWidth(context) > 0) _yearRail(),
      ],
    );
  }

  /// 右侧年份刻度：从新到旧，每年下方的小点数按该年照片数缩放
  Widget _yearRail() {
    // 收藏视图只展示收藏的照片：全库年份统计 / 总数不能拿来当收藏的侧栏（W-004）
    if (widget.favoriteOnly) return const SizedBox.shrink();
    final stats = _stats;
    if (stats == null || stats.byYear.isEmpty) return const SizedBox.shrink();
    // 过滤明显坏掉的年份（EXIF 损坏会产生 1899 / 2082 之类）
    final maxYear = DateTime.now().year + 1;
    final years = stats.byYear.where((e) {
      final y = (e['year'] as num?)?.toInt() ?? 0;
      return y >= 1970 && y <= maxYear;
    }).toList();
    if (years.isEmpty) return const SizedBox.shrink();
    final counts = years
        .map((e) => (e['count'] as num?)?.toInt() ?? 0)
        .toList();
    final maxCount = counts.reduce((a, b) => a > b ? a : b);
    return SizedBox(
      width: 64,
      child: ScrollConfiguration(
        behavior: ScrollConfiguration.of(context).copyWith(scrollbars: false),
        child: ListView(
          padding: const EdgeInsets.symmetric(vertical: NasTokens.spaceSm),
          children: [
            _YearTick(
              label: tr('photo.timeline.all'),
              count: stats.items,
              dots: 0,
              active: _visibleYear == null,
              onTap: () => _filterYear(null),
            ),
            for (var i = 0; i < years.length; i++)
              _YearTick(
                label: '${(years[i]['year'] as num).toInt()}',
                count: counts[i],
                dots: maxCount <= 0
                    ? 1
                    : (counts[i] / maxCount * 6).ceil().clamp(1, 6),
                active: _visibleYear == (years[i]['year'] as num).toInt(),
                onTap: () => _jumpToYear((years[i]['year'] as num).toInt()),
              ),
          ],
        ),
      ),
    );
  }

  Future<void> _filterYear(int? year) async {
    setState(() {
      _yearFilter = year;
      _visibleYear = year;
      // 从年视图 / 月份下钻回来时，闭区间必须清掉，否则"全部"仍带着上次的月份
      _fromSec = null;
      _toSec = null;
      _items = const [];
      _nextCursor = null;
      // 「全部」是从最新开始的完整时间轴，不需要再往上补
      _prevCursor = null;
      _anchorLocked = false;
    });
    if (_scroll.hasClients) _scroll.jumpTo(0);
    await _loadTimeline();
  }

  /// 年视图下钻：按年（month 为空）或某年某月把时间轴缩放成闭区间
  Future<void> _filterRange(int year, {int? month}) async {
    final from = DateTime(month == null ? year : year, month ?? 1, 1);
    final to = month == null
        ? DateTime(year + 1, 1, 1)
        : DateTime(year, month + 1, 1);
    setState(() {
      _yearFilter = year;
      _visibleYear = year;
      _fromSec = from.millisecondsSinceEpoch ~/ 1000;
      _toSec = to.millisecondsSinceEpoch ~/ 1000 - 1;
      _items = const [];
      _nextCursor = null;
      // 闭区间视图本身就是完整区间，不需要从顶部补更新的
      _prevCursor = null;
      _anchorLocked = false;
    });
    if (_scroll.hasClients) _scroll.jumpTo(0);
    await _loadTimeline();
  }

  Future<void> _openYearView() async {
    await Navigator.of(context).push(
      MaterialPageRoute(
        builder: (_) => PhotoYearViewPage(
          onPick: (year, month) => _filterRange(year, month: month),
        ),
      ),
    );
  }

  /// 另存原图：保存对话框 + 流式下载（.part 落地再改名，中断不留半张图）
  Future<void> _savePhoto(PhotoItem item) async {
    final messenger = ScaffoldMessenger.of(context);
    final name = item.path.split('/').last;
    try {
      final path = await PhotoDownload.save(
        url: _media.file(item.path),
        headers: _imageHeaders,
        suggestedName: name,
      );
      if (!mounted) return;
      if (path != null) {
        NasSnack.showOn(messenger, tr('photo.longPress.saved', {'path': path}));
      }
    } catch (e) {
      if (!mounted) return;
      NasSnack.showOn(
        messenger,
        tr('photo.longPress.saveFailed', {'error': '$e'}),
      );
    }
  }

  /// 打开交叉筛选面板（人物 / 场景 / 收藏 / 时间）。
  /// 取消返回 null（不动现状），清除返回空条件（退出筛选）。
  Future<void> _openFilterSheet() async {
    final outcome = await showDialog<_FilterOutcome>(
      context: context,
      builder: (_) =>
          _PhotoFilterSheet(initial: _filter, initialMediaType: _mediaType),
    );
    if (outcome == null || !mounted) return;
    setState(() {
      _filter = outcome.conditions;
      _filterSummary = outcome.summary;
      _mediaType = outcome.mediaType;
      _filterTotal = null;
      _items = const [];
      _nextCursor = null;
    });
    _selection.clear();
    if (_scroll.hasClients) _scroll.jumpTo(0);
    await _loadTimeline();
  }

  Future<void> _clearFilter() async {
    setState(() {
      _filter = null;
      _filterSummary = const [];
      _mediaType = _PhotoMediaType.all;
      _filterTotal = null;
      _items = const [];
      _nextCursor = null;
    });
    _selection.clear();
    if (_scroll.hasClients) _scroll.jumpTo(0);
    await _loadTimeline();
  }

  /// 筛选生效时的一条横幅：条件 + 命中总数 + 清除。
  /// 没有它的话，用户只看到"照片变少了"却找不到原因。
  Widget _filterChips() {
    final total = _filterTotal;
    final parts = <String>[
      if (_mediaType != _PhotoMediaType.all) tr(_mediaType.labelKey),
      ..._filterSummary,
    ];
    return Padding(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceSm,
        2,
        NasTokens.spaceSm,
        0,
      ),
      child: Row(
        children: [
          Icon(Icons.filter_alt, size: 14, color: context.nasTextSecondary),
          const SizedBox(width: 4),
          Expanded(
            child: Text(
              parts.join(' · '),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          ),
          // 类型是客户端本地过滤，服务端 total 是全量，显示出来会误导
          if (total != null && _mediaType == _PhotoMediaType.all)
            Text(
              tr('photo.filter.count', {'n': '$total'}),
              style: TextStyle(
                fontSize: NasTokens.fontCaption,
                color: context.nasTextSecondary,
              ),
            ),
          TextButton(
            onPressed: _clearFilter,
            child: Text(tr('photo.filter.clear')),
          ),
        ],
      ),
    );
  }

  /// 长按单张：菜单而不是直接进多选。直接进多选会让"只想收藏这一张"多两步。
  Future<void> _longPressPhoto(int index) async {
    final item = _visibleItems[index];
    final action = await showModalBottomSheet<String>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            ListTile(
              leading: const Icon(Icons.open_in_full),
              title: Text(tr('photo.longPress.open')),
              onTap: () => Navigator.pop(ctx, 'open'),
            ),
            // 定位到时间轴：移动端也留一条，和右键菜单同一个动作
            ListTile(
              leading: const Icon(Icons.my_location),
              title: Text(tr('photo.locate.action')),
              onTap: () => Navigator.pop(ctx, 'locate'),
            ),
            ListTile(
              leading: const Icon(Icons.travel_explore),
              title: Text(tr('photo.similar.title')),
              onTap: () => Navigator.pop(ctx, 'similar'),
            ),
            // 桌面端能真正"另存为"；Web 端没有稳定保存入口，退成复制原图链接
            if (PhotoDownload.supported)
              ListTile(
                leading: const Icon(Icons.download_outlined),
                title: Text(tr('photo.longPress.save')),
                onTap: () => Navigator.pop(ctx, 'save'),
              )
            else
              ListTile(
                leading: const Icon(Icons.link),
                title: Text(tr('photo.longPress.copyLink')),
                onTap: () => Navigator.pop(ctx, 'copyLink'),
              ),
            ListTile(
              leading: Icon(
                _isFavorite(item) ? Icons.favorite : Icons.favorite_border,
              ),
              title: Text(
                tr(
                  _isFavorite(item)
                      ? 'photo.longPress.unfavorite'
                      : 'photo.longPress.favorite',
                ),
              ),
              onTap: () => Navigator.pop(ctx, 'fav'),
            ),
            ListTile(
              leading: const Icon(Icons.checklist),
              title: Text(tr('photo.timeline.select')),
              onTap: () => Navigator.pop(ctx, 'select'),
            ),
            ListTile(
              leading: const Icon(Icons.delete_outline),
              title: Text(tr('photo.longPress.delete')),
              onTap: () => Navigator.pop(ctx, 'delete'),
            ),
          ],
        ),
      ),
    );
    if (!mounted || action == null) return;
    await _photoAction(action, item, index);
  }

  /// 右键菜单（桌面 / Web）：与长按菜单同一批动作，只是换成鼠标触发。
  List<NasMenuEntry> _photoMenuEntries(PhotoItem item, int index) {
    final fav = _isFavorite(item);
    return [
      NasMenuEntry(
        label: tr('photo.longPress.open'),
        icon: Icons.open_in_full,
        onSelected: () => _photoAction('open', item, index),
      ),
      // 定位图片：不管这张照片出现在哪个列表里，都能回到时间轴上它的位置
      photoLocateMenuEntry(context, item),
      NasMenuEntry(
        label: tr('photo.similar.title'),
        icon: Icons.travel_explore,
        onSelected: () => _photoAction('similar', item, index),
      ),
      NasMenuEntry(
        label: tr(
          PhotoDownload.supported
              ? 'photo.longPress.save'
              : 'photo.longPress.copyLink',
        ),
        icon: PhotoDownload.supported ? Icons.download_outlined : Icons.link,
        onSelected: () => _photoAction(
          PhotoDownload.supported ? 'save' : 'copyLink',
          item,
          index,
        ),
      ),
      NasMenuEntry(
        label: tr(
          fav ? 'photo.longPress.unfavorite' : 'photo.longPress.favorite',
        ),
        icon: fav ? Icons.favorite : Icons.favorite_border,
        onSelected: () => _photoAction('fav', item, index),
      ),
      const NasMenuEntry.divider(),
      NasMenuEntry(
        label: tr('photo.timeline.select'),
        icon: Icons.checklist,
        onSelected: () => _photoAction('select', item, index),
      ),
      NasMenuEntry(
        label: tr('photo.longPress.delete'),
        icon: Icons.delete_outline,
        danger: true,
        onSelected: () => _photoAction('delete', item, index),
      ),
    ];
  }

  /// 长按菜单与右键菜单共用的动作分发
  Future<void> _photoAction(String action, PhotoItem item, int index) async {
    switch (action) {
      case 'open':
        _openViewer(index);
      case 'similar':
        Navigator.of(context).push(
          MaterialPageRoute(
            builder: (_) => PhotoSimilarPage(
              photoId: item.id,
              title: item.path.split('/').last,
            ),
          ),
        );
      case 'fav':
        await _toggleFavorite(item);
      case 'save':
        await _savePhoto(item);
      case 'copyLink':
        await Clipboard.setData(ClipboardData(text: _media.file(item.path)));
        if (!mounted) return;
        NasSnack.show(context, tr('photo.longPress.linkCopied'));
      case 'locate':
        if (!mounted) return;
        unawaited(
          locatePhotoInTimeline(context, id: item.id, takenAt: item.takenAt),
        );
      case 'select':
        _selection.enter(initialId: item.id);
      case 'delete':
        if (!mounted) return;
        _selection
          ..clear()
          ..enter(initialId: item.id);
        await _deleteSelected();
    }
  }

  /// 时间轴工具栏：只保留「筛选 / 多选」两个动作。
  ///
  /// 「更多」菜单（排序 / 年视图 / 扫描 / 清理缺失）和刷新按钮在时间轴上
  /// 用不上，还把 390 宽的屏挤到溢出；低频动作在桌面端仍有自己的一排按钮。
  /// 手机端固定 3 列，缩放也没有意义。
  Widget _timelinePane() {
    final stats = _stats;
    final visible = _visibleItems;
    return NasSelectionOverlay(
      bar: _selecting && !isCompactWidth(context) ? _selectBar() : null,
      child: Column(
        children: [
          Padding(
            padding: const EdgeInsets.fromLTRB(
              NasTokens.spaceSm,
              2,
              NasTokens.spaceSm,
              0,
            ),
            child: Row(
              children: [
                Expanded(
                  child: widget.favoriteOnly
                      ? Text(
                          tr('nav.favorites'),
                          style: TextStyle(
                            fontSize: NasTokens.fontSubtitle,
                            fontWeight: FontWeight.w600,
                          ),
                        )
                      : NasSearchField(
                          controller: _searchCtrl,
                          hintText: tr('ui.photo.057'),
                          onClear: () {
                            setState(() {
                              _query = '';
                              _prevCursor = null;
                              _anchorLocked = false;
                            });
                            _resetHybrid();
                            _loadTimeline();
                          },
                          onSubmitted: (v) {
                            setState(() {
                              _query = v.trim();
                              // 搜索是独立结果集：清掉年份/区间锚点，否则会退回时间轴分支
                              _yearFilter = null;
                              _fromSec = null;
                              _toSec = null;
                              _prevCursor = null;
                              _anchorLocked = false;
                            });
                            _resetHybrid();
                            if (_scroll.hasClients) _scroll.jumpTo(0);
                            _loadTimeline();
                          },
                        ),
                ),
                const SizedBox(width: NasTokens.spaceSm),
                if (!isCompactWidth(context) && !widget.favoriteOnly)
                  Text(
                    stats == null
                        ? ''
                        : tr('photo.count', {'count': '${stats.items}'}),
                    style: TextStyle(
                      color: context.nasTextSecondary,
                      fontSize: NasTokens.fontCaption,
                    ),
                  ),
                if (!isCompactWidth(context))
                  IconButton(
                    tooltip: _asc
                        ? tr('photo.timeline.sortAsc')
                        : tr('photo.timeline.sortDesc'),
                    icon: Icon(
                      _asc ? Icons.arrow_upward : Icons.arrow_downward,
                    ),
                    onPressed: () {
                      setState(() => _asc = !_asc);
                      _loadTimeline();
                    },
                  ),
                if (!isCompactWidth(context)) ...[
                  IconButton(
                    tooltip: tr('photo.timeline.zoomOut'),
                    icon: const Icon(Icons.zoom_out),
                    onPressed: () => setState(
                      () => _thumbExtent = (_thumbExtent - 40).clamp(100, 320),
                    ),
                  ),
                  IconButton(
                    tooltip: tr('photo.timeline.zoomIn'),
                    icon: const Icon(Icons.zoom_in),
                    onPressed: () => setState(
                      () => _thumbExtent = (_thumbExtent + 40).clamp(100, 320),
                    ),
                  ),
                ],
                IconButton(
                  tooltip: tr('photo.filter.title'),
                  icon: Icon(
                    _filter == null
                        ? Icons.filter_alt_outlined
                        : Icons.filter_alt,
                    color: _filter == null
                        ? null
                        : Theme.of(context).colorScheme.primary,
                  ),
                  visualDensity: VisualDensity.compact,
                  padding: EdgeInsets.zero,
                  constraints: const BoxConstraints.tightFor(
                    width: 38,
                    height: 38,
                  ),
                  onPressed: _openFilterSheet,
                ),
                if (!isCompactWidth(context) && !widget.favoriteOnly)
                  IconButton(
                    tooltip: tr('photo.yearView.title'),
                    icon: const Icon(Icons.calendar_view_month),
                    onPressed: _openYearView,
                  ),
                NasSelectionToggleButton(
                  active: _selecting,
                  enterTooltip: tr('photo.timeline.select'),
                  onPressed: () =>
                      _selecting ? _selection.exit() : _selection.enter(),
                ),
                // 扫描 / 清理缺失：两个动作放一个菜单里。
                // 扫描改异步后拿不到「本次发现多少张已不存在」，所以清理缺失不能
                // 再挂成扫描结果上的一个 action，得有自己的入口。
                if (!isCompactWidth(context))
                  PopupMenuButton<String>(
                    tooltip: tr('common.scan'),
                    icon: const Icon(Icons.sync),
                    onSelected: (v) {
                      if (v == 'scan') _scan();
                      if (v == 'prune') _pruneMissing();
                    },
                    itemBuilder: (_) => [
                      PopupMenuItem(
                        value: 'scan',
                        child: Text(tr('common.scan')),
                      ),
                      PopupMenuItem(
                        value: 'prune',
                        child: Text(tr('ui.photo.048')),
                      ),
                    ],
                  ),
              ],
            ),
          ),
          // 多选条统一改为浮层（右下角），手机端由外壳底部工具条接管
          if (_filter != null || _mediaType != _PhotoMediaType.all)
            _filterChips(),
          if (_query.isNotEmpty && _hybridTags.isNotEmpty) _hybridInfoBar(),
          if (_query.isNotEmpty &&
              _hybridTags.isEmpty &&
              _hybridUnmatched.isNotEmpty)
            _hybridInfoBar(),
          Expanded(
            child: _loading
                ? const NasLoading()
                : _error != null
                ? NasErrorState(message: _error!, onRetry: _bootstrap)
                : visible.isEmpty
                ? NasEmptyState(
                    title: widget.favoriteOnly
                        ? tr('photo.favorites.emptyTitle')
                        : _query.isEmpty
                        ? tr('ui.photo.058')
                        : tr('ui.photo.059'),
                    message: widget.favoriteOnly
                        ? tr('photo.favorites.emptyHint')
                        : _libraries.isEmpty
                        ? tr('ui.photo.h7ed401')
                        : tr('ui.photo.h02e23f'),
                    icon: widget.favoriteOnly
                        ? Icons.favorite_border
                        : Icons.photo_library_outlined,
                  )
                : LayoutBuilder(
                    builder: (context, c) {
                      // 手机端固定 3 列（2026-11-04 用户要求：一行 3 个、就用这个大小）。
                      // 桌面沿用「160 基准 → 6 列」的缩放换算。
                      final compactGrid =
                          layoutFor(c.maxWidth) == LayoutMode.compact;
                      final cols = compactGrid
                          ? 3
                          : (6 * 160 / _thumbExtent).round().clamp(2, 12);

                      Widget tileAt(int index, PhotoItem item) {
                        if (_selecting) {
                          final picked = _selected.contains(item.id);
                          // 选择态视觉与电视剧列表一致：封面原样，左上角圆勾
                          return NasSelectionCover(
                            selected: picked,
                            child: _PhotoTile(
                              item: item,
                              url: _thumbUrlOf(item),
                              headers: _imageHeaders,
                              favorite: _isFavorite(item),
                              onToggleFavorite: () => _toggleFavorite(item),
                              showFavorite: false,
                              // 键盘 / D-pad 的 Enter 也走选择逻辑
                              onTap: () => _selection.toggle(item.id),
                            ),
                          );
                        }
                        // 桌面 / Web 右键：与长按同一批动作（多选态下不弹）
                        return NasContextMenuRegion(
                          entries: _photoMenuEntries(item, index),
                          child: _PhotoTile(
                            item: item,
                            url: _thumbUrlOf(item),
                            headers: _imageHeaders,
                            favorite: _isFavorite(item),
                            onToggleFavorite: () => _toggleFavorite(item),
                            showFavorite: false,
                            focused: item.id == _focusId,
                            onTap: () => _openViewer(index),
                            onLongPress: () => _longPressPhoto(index),
                          ),
                        );
                      }

                      // 按「天」分组：每天一个日期标题 + 一组圆角照片卡（2026-12-18 视觉升级）
                      final slivers = <Widget>[];
                      var groupStart = 0;
                      var groupDay = '';
                      var groupItems = <PhotoItem>[];

                      void flushGroup() {
                        if (groupItems.isEmpty) return;
                        final items = groupItems;
                        final start = groupStart;
                        final daySeconds = items.first.takenAt;
                        slivers.add(
                          SliverPadding(
                            padding: const EdgeInsets.fromLTRB(14, 0, 14, 6),
                            sliver: SliverToBoxAdapter(
                              child: _TimelineDayHeader(seconds: daySeconds),
                            ),
                          ),
                        );
                        slivers.add(
                          SliverPadding(
                            padding: const EdgeInsets.symmetric(horizontal: 12),
                            sliver: SliverGrid(
                              gridDelegate:
                                  SliverGridDelegateWithFixedCrossAxisCount(
                                crossAxisCount: cols,
                                crossAxisSpacing: 8,
                                mainAxisSpacing: 8,
                              ),
                              delegate: SliverChildBuilderDelegate(
                                (context, i) => tileAt(start + i, items[i]),
                                childCount: items.length,
                              ),
                            ),
                          ),
                        );
                      }

                      for (var i = 0; i < visible.length; i++) {
                        final item = visible[i];
                        final day = _dayKey(item.takenAt);
                        if (groupItems.isNotEmpty && day != groupDay) {
                          flushGroup();
                          groupItems = <PhotoItem>[];
                          groupStart = i;
                        }
                        groupDay = day;
                        groupItems.add(item);
                      }
                      flushGroup();

                      return CustomScrollView(
                        controller: _scroll,
                        slivers: [
                          const SliverToBoxAdapter(child: SizedBox(height: 2)),
                          ...slivers,
                          if (_loadingMore)
                            const SliverToBoxAdapter(
                              child: Padding(
                                padding: EdgeInsets.all(18),
                                child: Center(
                                  child: CircularProgressIndicator(),
                                ),
                              ),
                            ),
                          const SliverToBoxAdapter(child: SizedBox(height: 16)),
                        ],
                      );
                    },
                  ),
          ),
        ],
      ),
    );
  }

  Widget _albumPane() {
    return Column(
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceMd,
            NasTokens.spaceSm,
            NasTokens.spaceSm,
            0,
          ),
          child: Row(
            children: [
              Expanded(
                child: Text(
                  tr('ui.photo.053'),
                  style: TextStyle(
                    fontSize: NasTokens.fontSubtitle,
                    fontWeight: FontWeight.w600,
                  ),
                ),
              ),
              TextButton.icon(
                onPressed: _createAlbum,
                icon: const Icon(Icons.add, size: 18),
                label: Text(tr('ui.photo.050')),
              ),
            ],
          ),
        ),
        Expanded(
          child: RefreshIndicator(
            onRefresh: _refreshAlbums,
            child: _albums.isEmpty
                ? ListView(
                    children: [
                      NasEmptyState(
                        title: tr('ui.photo.060'),
                        icon: Icons.photo_album_outlined,
                      ),
                    ],
                  )
                : ListView.separated(
                    padding: const EdgeInsets.symmetric(
                      vertical: NasTokens.spaceSm,
                    ),
                    itemCount: _albums.length,
                    separatorBuilder: (_, _) => const Divider(height: 1),
                    itemBuilder: (context, i) {
                      final album = _albums[i];
                      return ListTile(
                        leading: album.coverPath == null
                            ? const Icon(Icons.photo_album_outlined)
                            : SizedBox(
                                width: 48,
                                height: 48,
                                child: NasCoverImage(
                                  url: _thumbUrl(album.coverPath!, size: 320),
                                  headers: _imageHeaders,
                                  cacheWidth: 96,
                                  icon: Icons.broken_image_outlined,
                                ),
                              ),
                        title: Row(
                          children: [
                            Flexible(
                              child: Text(
                                album.name,
                                overflow: TextOverflow.ellipsis,
                              ),
                            ),
                            // 规则相册打个角标：不然用户分不清「这册是我一张张挑的」还是「它自己长的」
                            if (album.ruleCount > 0)
                              Padding(
                                padding: const EdgeInsets.only(
                                  left: NasTokens.spaceXs,
                                ),
                                child: Tooltip(
                                  message: tr('photo.album.rulesHint'),
                                  child: Icon(
                                    Icons.auto_awesome,
                                    size: 14,
                                    color: Theme.of(context)
                                        .colorScheme
                                        .primary,
                                  ),
                                ),
                              ),
                          ],
                        ),
                        subtitle: Text(
                          [
                            tr('photo.count', {'count': '${album.items}'}),
                            if ((album.description ?? '').isNotEmpty)
                              album.description!,
                          ].join('  ·  '),
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                        ),
                        trailing: Row(
                          mainAxisSize: MainAxisSize.min,
                          children: [
                            IconButton(
                              tooltip: tr('photo.album.moveUp'),
                              icon: const Icon(Icons.arrow_upward, size: 18),
                              onPressed: i == 0
                                  ? null
                                  : () => _moveAlbum(album, -1),
                            ),
                            IconButton(
                              tooltip: tr('photo.album.moveDown'),
                              icon: const Icon(Icons.arrow_downward, size: 18),
                              onPressed: i == _albums.length - 1
                                  ? null
                                  : () => _moveAlbum(album, 1),
                            ),
                            PopupMenuButton<String>(
                              onSelected: (v) {
                                if (v == 'edit') _editAlbum(album);
                                if (v == 'delete') _deleteAlbum(album);
                              },
                              itemBuilder: (ctx) => [
                                PopupMenuItem(
                                  value: 'edit',
                                  child: Text(tr('photo.album.edit')),
                                ),
                                PopupMenuItem(
                                  value: 'delete',
                                  child: Text(tr('ui.photo.052')),
                                ),
                              ],
                            ),
                          ],
                        ),
                        onTap: () async {
                          await Navigator.of(context).push(
                            MaterialPageRoute<void>(
                              builder: (_) => _AlbumDetailPage(
                                album: album,
                                imageUrl: _thumbUrl,
                                headers: _imageHeaders,
                              ),
                            ),
                          );
                          await _refreshAlbums();
                        },
                      );
                    },
                  ),
          ),
        ),
      ],
    );
  }
}

class _YearTick extends StatelessWidget {
  const _YearTick({
    required this.label,
    required this.count,
    required this.dots,
    required this.active,
    required this.onTap,
  });

  final String label;
  final int count;
  final int dots;
  final bool active;
  final VoidCallback onTap;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final color = active ? scheme.primary : context.nasTextSecondary;
    return InkWell(
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(vertical: 6),
        child: Column(
          children: [
            Text(
              label,
              style: TextStyle(
                fontSize: 11,
                fontWeight: active ? FontWeight.w700 : FontWeight.w500,
                color: color,
              ),
            ),
            const SizedBox(height: 4),
            if (dots > 0)
              Row(
                mainAxisAlignment: MainAxisAlignment.center,
                mainAxisSize: MainAxisSize.min,
                children: [
                  for (var i = 0; i < dots; i++)
                    Container(
                      margin: const EdgeInsets.symmetric(horizontal: 1),
                      width: 3,
                      height: 3,
                      decoration: BoxDecoration(
                        color: color.withValues(alpha: 0.75),
                        shape: BoxShape.circle,
                      ),
                    ),
                ],
              ),
            const SizedBox(height: 2),
            Text(
              '$count',
              style: TextStyle(
                fontSize: 9,
                color: color.withValues(alpha: 0.8),
              ),
            ),
          ],
        ),
      ),
    );
  }
}

String _dayKey(int seconds) {
  final d = DateTime.fromMillisecondsSinceEpoch(seconds * 1000);
  return '${d.year}-${d.month}-${d.day}';
}

String _clock(int seconds) {
  final d = DateTime.fromMillisecondsSinceEpoch(seconds * 1000);
  return '${d.hour.toString().padLeft(2, '0')}:${d.minute.toString().padLeft(2, '0')}';
}

/// 时间轴日期分组标题：今天 / 昨天 / M月d日（跨年带年份）。
class _TimelineDayHeader extends StatelessWidget {
  const _TimelineDayHeader({required this.seconds});

  final int seconds;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    final d = DateTime.fromMillisecondsSinceEpoch(seconds * 1000);
    final now = DateTime.now();
    final today = DateTime(now.year, now.month, now.day);
    final day = DateTime(d.year, d.month, d.day);
    final diff = today.difference(day).inDays;
    final String title;
    if (diff == 0) {
      title = tr('photo.timeline.today');
    } else if (diff == 1) {
      title = tr('photo.date.yesterday');
    } else if (d.year == now.year) {
      title = tr('photo.timeline.dateFmt', {
        'm': '${d.month}',
        'd': '${d.day}',
      });
    } else {
      title = tr('photo.timeline.dateYearFmt', {
        'y': '${d.year}',
        'm': '${d.month}',
        'd': '${d.day}',
      });
    }
    return Padding(
      padding: const EdgeInsets.fromLTRB(2, 10, 2, 4),
      child: Text(
        title,
        style: TextStyle(
          fontSize: 15,
          fontWeight: FontWeight.w700,
          color: scheme.onSurface,
        ),
      ),
    );
  }
}

class _PhotoTile extends StatelessWidget {
  const _PhotoTile({
    required this.item,
    required this.url,
    required this.headers,
    required this.favorite,
    required this.onToggleFavorite,
    required this.onTap,
    this.onLongPress,
    this.showFavorite = true,
    this.focused = false,
  });

  final PhotoItem item;
  final String url;
  final Map<String, String> headers;
  final bool favorite;
  final VoidCallback onToggleFavorite;
  final VoidCallback onTap;

  /// 长按菜单（多选 / 找相似 / 收藏 / 删除）
  final VoidCallback? onLongPress;

  /// 时间轴不显示收藏角标（收藏在左栏独立页 + 多选操作）
  final bool showFavorite;

  /// 「定位图片」刚跳过来的那一张：画一圈高亮描边，几秒后自动收掉
  final bool focused;

  @override
  Widget build(BuildContext context) {
    final scheme = Theme.of(context).colorScheme;
    // 圆角跟随风格包（汽水 20 → 14；墨白 12 → 9；夜航 18 → 13）
    final radius = (context.nasStyle.cardRadius * 0.72).clamp(8.0, 16.0);
    final tile = InkWell(
      onTap: onTap,
      onLongPress: onLongPress,
      child: ClipRRect(
        borderRadius: BorderRadius.circular(radius),
        child: Stack(
          fit: StackFit.expand,
          children: [
            NasCoverImage(
              url: url,
              headers: headers,
              cacheWidth: 320,
              borderRadius: radius,
              icon: Icons.broken_image_outlined,
            ),
            // 底部压暗场：左下角时间 / 右下角时长在亮图上也能看清（与效果图一致）
            Positioned.fill(
              child: IgnorePointer(
                child: DecoratedBox(
                  decoration: BoxDecoration(
                    gradient: LinearGradient(
                      begin: Alignment.topCenter,
                      end: Alignment.bottomCenter,
                      stops: const [0.55, 1],
                      colors: [
                        Colors.transparent,
                        Colors.black.withValues(alpha: 0.55),
                      ],
                    ),
                  ),
                ),
              ),
            ),
            if (showFavorite)
              Positioned(
                top: 6,
                right: 6,
                child: Material(
                  color: Colors.black38,
                  shape: const CircleBorder(),
                  child: InkWell(
                    customBorder: const CircleBorder(),
                    onTap: onToggleFavorite,
                    child: Padding(
                      padding: const EdgeInsets.all(5),
                      child: Icon(
                        favorite ? Icons.favorite : Icons.favorite_border,
                        size: 16,
                        color: favorite ? Colors.redAccent : Colors.white,
                      ),
                    ),
                  ),
                ),
              ),
            // 视频：中央播放标 + 右下角时长胶囊（时长未知就不显示，别写 0:00）
            if (isVideoItem(item)) ...[
              const Center(
                child: Icon(
                  Icons.play_circle_fill,
                  size: 30,
                  color: Colors.white70,
                ),
              ),
              if ((item.durationMs ?? 0) > 0)
                Positioned(
                  right: 8,
                  bottom: 6,
                  child: Container(
                    padding: const EdgeInsets.symmetric(
                      horizontal: 7,
                      vertical: 2,
                    ),
                    decoration: BoxDecoration(
                      color: Colors.black.withValues(alpha: 0.5),
                      borderRadius: BorderRadius.circular(999),
                    ),
                    child: Text(
                      formatDurationMs(item.durationMs ?? 0),
                      style: const TextStyle(
                        fontSize: 10,
                        height: 1.1,
                        fontWeight: FontWeight.w600,
                        color: Colors.white,
                      ),
                    ),
                  ),
                ),
            ],
            // 动态照片：左上角只放一个图标（2026-11-27 要求：不要文字）
            if (isLiveItem(item))
              Positioned(
                left: 7,
                top: 7,
                child: Container(
                  padding: const EdgeInsets.all(3),
                  decoration: BoxDecoration(
                    color: Colors.black.withValues(alpha: 0.42),
                    borderRadius: BorderRadius.circular(6),
                  ),
                  child: const Icon(
                    Icons.motion_photos_on,
                    size: 12,
                    color: Colors.white,
                  ),
                ),
              ),
            // 左下角只显示拍摄时间（日期已经在分组标题里，不再重复占角标）
            Positioned(
              left: 8,
              bottom: 6,
              child: Text(
                _clock(item.takenAt),
                style: const TextStyle(
                  fontSize: 10.5,
                  height: 1.1,
                  fontWeight: FontWeight.w600,
                  color: Colors.white,
                  shadows: [Shadow(color: Colors.black54, blurRadius: 4)],
                ),
              ),
            ),
          ],
        ),
      ),
    );
    if (!focused) return tile;
    // 定位过来的那一张：亮一圈描边 + 外发光，让视线立刻落上去
    return Container(
      decoration: BoxDecoration(
        borderRadius: BorderRadius.circular(radius + 2),
        border: Border.all(color: scheme.primary, width: 2),
        boxShadow: [
          BoxShadow(
            color: scheme.primary.withValues(alpha: 0.35),
            blurRadius: 12,
          ),
        ],
      ),
      child: tile,
    );
  }
}

class _AlbumDetailPage extends StatefulWidget {
  const _AlbumDetailPage({
    required this.album,
    required this.imageUrl,
    required this.headers,
  });

  final PhotoAlbum album;
  final String Function(String path) imageUrl;
  final Map<String, String> headers;

  @override
  State<_AlbumDetailPage> createState() => _AlbumDetailPageState();
}

class _AlbumDetailPageState extends State<_AlbumDetailPage> {
  bool _loading = true;
  String? _error;
  List<PhotoItem> _items = const [];

  /// 本地收藏态覆盖：切换后不必整页重拉
  final Map<String, bool> _favOverride = <String, bool>{};

  /// 当前封面（服务端返回的可能被单独还原/移出，所以自己留一份）
  String? _coverId;

  @override
  void initState() {
    super.initState();
    _coverId = widget.album.coverItemId;
    _load();
  }

  Future<void> _setCover(PhotoItem item) async {
    try {
      await ApiSession.instance.client.photoAlbumUpdate(
        body: PhotoAlbumUpdateBody(
          albumId: widget.album.id,
          coverItemId: item.id,
        ),
      );
      if (!mounted) return;
      setState(() => _coverId = item.id);
      NasSnack.show(context, tr('photo.album.coverSet'));
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('common.saveFailed', {'error': '$e'}));
    }
  }

  /// 长按照片：设封面 / 移出 / 收藏。此前长按直接移出且无提示，误触就丢。
  Future<void> _photoMenu(PhotoItem item) async {
    final action = await showModalBottomSheet<String>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Column(
          mainAxisSize: MainAxisSize.min,
          children: [
            ListTile(
              leading: const Icon(Icons.star_outline),
              title: Text(tr('photo.album.setCover')),
              enabled: _coverId != item.id,
              onTap: () => Navigator.pop(ctx, 'cover'),
            ),
            ListTile(
              leading: Icon(
                _isFav(item) ? Icons.favorite : Icons.favorite_border,
              ),
              title: Text(
                tr(
                  _isFav(item)
                      ? 'photo.longPress.unfavorite'
                      : 'photo.longPress.favorite',
                ),
              ),
              onTap: () => Navigator.pop(ctx, 'fav'),
            ),
            ListTile(
              leading: const Icon(Icons.my_location),
              title: Text(tr('photo.locate.action')),
              onTap: () => Navigator.pop(ctx, 'locate'),
            ),
            ListTile(
              leading: const Icon(Icons.remove_circle_outline),
              title: Text(tr('photo.album.removePhoto')),
              onTap: () => Navigator.pop(ctx, 'remove'),
            ),
          ],
        ),
      ),
    );
    if (!mounted || action == null) return;
    switch (action) {
      case 'cover':
        await _setCover(item);
      case 'fav':
        await _toggleFav(item);
      case 'locate':
        locatePhotoInTimeline(context, id: item.id, takenAt: item.takenAt);
      case 'remove':
        await _remove(item);
    }
  }

  bool _isFav(PhotoItem item) => _favOverride[item.id] ?? item.favorite;

  Future<void> _toggleFav(PhotoItem item) async {
    final next = !_isFav(item);
    setState(() => _favOverride[item.id] = next);
    try {
      await ApiSession.instance.client.photoFavoriteSet(
        body: PhotoFavoriteBody(ids: [item.id], favorite: next),
      );
    } catch (e) {
      if (!mounted) return;
      setState(() => _favOverride[item.id] = !next);
      NasSnack.show(context, e.toString());
    }
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.photoAlbumItems(
        albumId: widget.album.id,
        limit: 200,
      );
      if (!mounted) return;
      setState(() {
        _items = res.items;
        _loading = false;
      });
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = e.toString();
        _loading = false;
      });
    }
  }

  Future<void> _remove(PhotoItem item) async {
    try {
      await ApiSession.instance.client.photoAlbumRemove(
        body: PhotoAlbumMembersBody(
          albumId: widget.album.id,
          itemIds: [item.id],
        ),
      );
      await _load();
    } catch (e) {
      if (!mounted) return;
      NasSnack.show(context, tr('photo.removeFailed', {'error': '$e'}));
    }
  }

  /// 相册详情里点图看大图。此前这一格的 onTap 是空的 —— 点一张图没有任何反馈。
  Future<void> _openViewer(int index) async {
    if (_items.isEmpty) return;
    await Navigator.of(context).push(
      MaterialPageRoute<void>(
        builder: (_) => PhotoViewerPage(items: _items, initialIndex: index),
      ),
    );
  }

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: AppBar(
        title: Column(
          crossAxisAlignment: CrossAxisAlignment.start,
          mainAxisSize: MainAxisSize.min,
          children: [
            Text(widget.album.name),
            if ((widget.album.description ?? '').isNotEmpty)
              Text(
                widget.album.description!,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: context.nasTextSecondary,
                ),
              ),
          ],
        ),
      ),
      body: _loading
          ? const NasLoading()
          : _error != null
          ? NasErrorState(message: _error!, onRetry: _load)
          : _items.isEmpty
          ? NasEmptyState(
              title: tr('ui.photo.062'),
              message: tr('ui.photo.hc324d6'),
              icon: Icons.photo_album_outlined,
            )
          : LayoutBuilder(
              builder: (context, c) {
                final columns = gridColumns(c.maxWidth);
                return GridView.builder(
                  padding: const EdgeInsets.all(NasTokens.spaceSm),
                  gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
                    crossAxisCount: columns,
                    crossAxisSpacing: NasTokens.spaceXs,
                    mainAxisSpacing: NasTokens.spaceXs,
                  ),
                  itemCount: _items.length,
                  itemBuilder: (context, i) {
                    final item = _items[i];
                    return NasContextMenuRegion(
                      entries: [
                        NasMenuEntry(
                          label: tr('photo.longPress.open'),
                          icon: Icons.open_in_full,
                          onSelected: () => _openViewer(i),
                        ),
                        photoLocateMenuEntry(context, item),
                        NasMenuEntry(
                          label: tr(
                            _isFav(item)
                                ? 'photo.longPress.unfavorite'
                                : 'photo.longPress.favorite',
                          ),
                          icon: _isFav(item)
                              ? Icons.favorite
                              : Icons.favorite_border,
                          onSelected: () => _toggleFav(item),
                        ),
                        const NasMenuEntry.divider(),
                        NasMenuEntry(
                          label: tr('photo.album.removePhoto'),
                          icon: Icons.remove_circle_outline,
                          danger: true,
                          onSelected: () => _remove(item),
                        ),
                      ],
                      child: GestureDetector(
                        onLongPress: () => _photoMenu(item),
                        child: Stack(
                          fit: StackFit.expand,
                          children: [
                            _PhotoTile(
                              item: item,
                              url: widget.imageUrl(item.path),
                              headers: widget.headers,
                              favorite: _isFav(item),
                              onToggleFavorite: () => _toggleFav(item),
                              onTap: () => _openViewer(i),
                            ),
                            if (_coverId == item.id)
                              Positioned(
                                left: 4,
                                top: 4,
                                child: Container(
                                  padding: const EdgeInsets.symmetric(
                                    horizontal: 5,
                                    vertical: 1,
                                  ),
                                  decoration: BoxDecoration(
                                    color: Theme.of(context)
                                        .colorScheme
                                        .primary,
                                    borderRadius: BorderRadius.circular(4),
                                  ),
                                  child: Text(
                                    tr('photo.album.coverBadge'),
                                    style: const TextStyle(
                                      color: Colors.white,
                                      fontSize: 10,
                                    ),
                                  ),
                                ),
                              ),
                          ],
                        ),
                      ),
                    );
                  },
                );
              },
            ),
    );
  }
}

/// 交叉筛选的结果：`conditions == null` 表示"清除筛选"，返回 null 表示"取消"。
class _FilterOutcome {
  const _FilterOutcome(this.conditions, this.summary, this.mediaType);

  final PhotoSmartRuleConditions? conditions;
  final List<String> summary;

  /// 类型是客户端本地过滤，与服务端 conditions 分开放。
  final _PhotoMediaType mediaType;
}

/// 时间轴交叉筛选面板：类型 × 人物 × 收藏 × 时间 × 地点，多条件是**与**关系。
///
/// 条件判据走服务端 `/photo/filter`（与智能规则同一套 where），
/// 这里只负责收集条件 —— 不在客户端拼 SQL 语义，避免两边结果对不上。
/// 「类型」是唯一例外：契约里没有这个字段，按 PhotoItem 本地过滤。
class _PhotoFilterSheet extends StatefulWidget {
  const _PhotoFilterSheet({this.initial, this.initialMediaType});

  final PhotoSmartRuleConditions? initial;
  final _PhotoMediaType? initialMediaType;

  @override
  State<_PhotoFilterSheet> createState() => _PhotoFilterSheetState();
}

class _PhotoFilterSheetState extends State<_PhotoFilterSheet> {
  bool _loading = true;
  List<PhotoFaceClusterItem> _clusters = const [];
  String? _person;
  String? _personName;
  bool _favorite = false;
  PhotoSmartRulePlace? _place;
  late _PhotoMediaType _mediaType;

  /// 0 = 全部，1 = 近一年，3 = 近三年
  int _timePreset = 0;

  @override
  void initState() {
    super.initState();
    final init = widget.initial;
    _person = init?.faceClusterId;
    _favorite = init?.favorite == true;
    _place = init?.place;
    _mediaType = widget.initialMediaType ?? _PhotoMediaType.all;
    if (init?.from != null) {
      final yearsAgo =
          (DateTime.now().millisecondsSinceEpoch ~/ 1000 - init!.from!) ~/
          31536000;
      _timePreset = yearsAgo >= 3 ? 3 : (yearsAgo >= 1 ? 1 : 0);
    }
    _load();
  }

  Future<void> _load() async {
    final client = ApiSession.instance.client;
    try {
      // 不传 minCount：跟随「AI 设置 → 人脸显示下限」，避免碎片组铺满筛选面板
      final clusters = await client.photoFaceClustersAll();
      if (mounted) {
        setState(() {
          // 只显示有命名的人物：未命名簇没有可辨识的名字，点了也不知道筛的是谁。
          _clusters = clusters
              .where((c) => (c.name ?? '').trim().isNotEmpty)
              .toList(growable: false);
        });
      }
    } catch (_) {
      // 人脸模型没跑过：这一栏空着即可，不影响其它条件
    }
    if (!mounted) return;
    setState(() {
      _loading = false;
      // 已知人物：把名字回填到摘要里（服务端返回的是 id，界面要给人看）
      final matched = _clusters.where((c) => c.id == _person);
      if (matched.isNotEmpty) _personName = matched.first.name;
    });
  }

  String _clusterLabel(PhotoFaceClusterItem c) => (c.name ?? '').trim();

  void _apply() {
    final now = DateTime.now();
    int? from;
    if (_timePreset == 1) {
      from =
          now.subtract(const Duration(days: 365)).millisecondsSinceEpoch ~/
          1000;
    } else if (_timePreset == 3) {
      from =
          DateTime(now.year - 3, now.month, now.day).millisecondsSinceEpoch ~/
          1000;
    }
    final typed = _mediaType != _PhotoMediaType.all;
    final any =
        _person != null || _favorite || from != null || _place != null || typed;
    if (!any) {
      Navigator.pop(
        context,
        const _FilterOutcome(null, [], _PhotoMediaType.all),
      );
      return;
    }
    final summary = <String>[
      if (typed) tr(_mediaType.labelKey),
      ?_personName,
      if (_favorite) tr('photo.filter.chipFavorite'),
      if (from != null)
        tr(
          _timePreset == 1
              ? 'photo.filter.lastYear'
              : 'photo.filter.last3Years',
        ),
      if (_place != null)
        tr('photo.filter.placeChip', {
          'km': '${(_place!.radiusKm ?? 10).round()}',
        }),
    ];
    Navigator.pop(
      context,
      _FilterOutcome(
        PhotoSmartRuleConditions(
          faceClusterId: _person,
          favorite: _favorite ? true : null,
          from: from,
          place: _place,
        ),
        summary,
        _mediaType,
      ),
    );
  }

  Widget _sectionTitle(String text) => Padding(
    padding: const EdgeInsets.only(
      top: NasTokens.spaceSm,
      bottom: NasTokens.spaceXs,
    ),
    child: Text(
      text,
      style: TextStyle(
        fontSize: NasTokens.fontCaption,
        fontWeight: FontWeight.w600,
        color: context.nasTextSecondary,
      ),
    ),
  );

  @override
  Widget build(BuildContext context) {
    // 固定 520 宽在手机上会把底部「地图选点 / 距离」整行裁掉，按屏幕收一档。
    final screen = MediaQuery.sizeOf(context);
    final width = (screen.width - 48).clamp(240.0, 520.0);
    final height = (screen.height - 200).clamp(260.0, 440.0);
    return AlertDialog(
      title: Text(tr('photo.filter.title')),
      content: SizedBox(
        width: width,
        height: height,
        child: _loading
            ? const NasLoading()
            : ListView(
                children: [
                  // 类型放最上面，默认「全部」
                  _sectionTitle(tr('photo.filter.type')),
                  Wrap(
                    spacing: 6,
                    runSpacing: 2,
                    children: [
                      for (final t in _PhotoMediaType.values)
                        NasChip(
                          visualDensity: VisualDensity.compact,
                          label: Text(tr(t.labelKey)),
                          selected: _mediaType == t,
                          onSelected: (_) => setState(() => _mediaType = t),
                        ),
                    ],
                  ),
                  _sectionTitle(tr('photo.filter.person')),
                  if (_clusters.isEmpty)
                    Text(
                      tr('photo.filter.nonePerson'),
                      style: TextStyle(
                        fontSize: NasTokens.fontCaption,
                        color: context.nasTextSecondary,
                      ),
                    )
                  else
                    Wrap(
                      spacing: 6,
                      runSpacing: 2,
                      children: [
                        for (final c in _clusters.take(24))
                          NasChip(
                            visualDensity: VisualDensity.compact,
                            label: Text(_clusterLabel(c)),
                            selected: _person == c.id,
                            onSelected: (v) => setState(() {
                              _person = v ? c.id : null;
                              _personName = v ? _clusterLabel(c) : null;
                            }),
                          ),
                      ],
                    ),
                  SwitchListTile(
                    dense: true,
                    contentPadding: EdgeInsets.zero,
                    title: Text(tr('photo.filter.favorite')),
                    value: _favorite,
                    onChanged: (v) => setState(() => _favorite = v),
                  ),
                  _sectionTitle(tr('photo.filter.time')),
                  Wrap(
                    spacing: 6,
                    children: [
                      for (final (value, key) in const [
                        (0, 'photo.filter.all'),
                        (1, 'photo.filter.lastYear'),
                        (3, 'photo.filter.last3Years'),
                      ])
                        NasChip(
                          visualDensity: VisualDensity.compact,
                          label: Text(tr(key)),
                          selected: _timePreset == value,
                          onSelected: (_) =>
                              setState(() => _timePreset = value),
                        ),
                    ],
                  ),
                  const SizedBox(height: NasTokens.spaceSm),
                  // 地图选点 / 距离这一行原来用 Row + 固定 520 宽的对话框，
                  // 手机上直接被裁到屏幕外；改 Wrap + 自适应宽度。
                  Wrap(
                    spacing: 6,
                    runSpacing: 4,
                    crossAxisAlignment: WrapCrossAlignment.center,
                    children: [
                      OutlinedButton.icon(
                        onPressed: () async {
                          final picked = await showPhotoPlacePicker(
                            context,
                            initial: _place,
                          );
                          if (picked == null || !mounted) return;
                          setState(() => _place = picked);
                        },
                        icon: const Icon(Icons.place_outlined, size: 18),
                        label: Text(
                          _place == null
                              ? tr('photo.filter.pickPlace')
                              : tr('photo.filter.placeChip', {
                                  'km': '${(_place!.radiusKm ?? 10).round()}',
                                }),
                        ),
                      ),
                      if (_place != null)
                        IconButton(
                          tooltip: tr('photo.filter.placeClear'),
                          icon: const Icon(Icons.close, size: 18),
                          onPressed: () => setState(() => _place = null),
                        ),
                    ],
                  ),
                  const SizedBox(height: NasTokens.spaceSm),
                  Text(
                    tr('photo.filter.hint'),
                    style: TextStyle(
                      fontSize: NasTokens.fontMicro,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ],
              ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(
            context,
            const _FilterOutcome(null, [], _PhotoMediaType.all),
          ),
          child: Text(tr('photo.filter.clear')),
        ),
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text(tr('common.cancel')),
        ),
        FilledButton(onPressed: _apply, child: Text(tr('photo.filter.apply'))),
      ],
    );
  }
}
