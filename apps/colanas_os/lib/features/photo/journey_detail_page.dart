import 'dart:async';

import 'package:flutter/foundation.dart' show kDebugMode;
import 'package:material_ui/material_ui.dart';
import 'package:flutter_map/flutter_map.dart';
import 'package:latlong2/latlong.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/client_log.dart';
import '../../core/gcj02.dart';
import '../../core/map_tiles.dart';
import '../../core/session.dart';
import 'journey_player.dart';
import 'journey_trail.dart';

/// 一趟旅程的回放页：地图跟随 + 时间轴 + 照片 + 结尾总结。
///
/// 分工（对应设计稿 ⑥）：
///   - 骨架（停靠 / 移动段）来自 `/photo/journey/trips/{id}`；
///   - 帧来自 `/photo/journey/trips/{id}/frames`，服务端保证「按时间、按站分散」；
///   - 这里只做「按进度找帧 + 顺着站点画线」，不再自己判停留。
class JourneyDetailPage extends StatefulWidget {
  const JourneyDetailPage({super.key, required this.tripId, this.trip});

  final String tripId;

  /// 列表带过来的摘要：先画标题，避免进页面先空一屏
  final PhotoJourneyTripSummary? trip;

  @override
  State<JourneyDetailPage> createState() => _JourneyDetailPageState();
}

class _JourneyDetailPageState extends State<JourneyDetailPage> {
  bool _loading = true;
  String? _error;
  PhotoJourneyTripDetail? _detail;
  JourneyPlayer? _player;

  final MapController _map = MapController();
  bool _mapReady = false;

  /// 初始层级：只在首次进入地图时作为起点，之后用户缩放到哪就保持哪。
  /// 点照片点只移动镜头位置，不改变当前缩放级别。
  static const double _focusZoom = 10;

  /// 瓦片下载器只建一次（地图每帧都会问「这张图的 provider 是谁」）。
  ///
  /// 用的是 `ProxyTileProvider`（`NetworkImage`）而不是 `NetworkTileProvider`：
  /// 后者在 Web 上失败会被吞成透明图，地图就是一片灰 —— 2026-12-10 那次
  /// 「只有路线没有底图」就是踩在这儿。
  late final ProxyTileProvider _tileProvider = ProxyTileProvider(
    headers: tileProxyHeaders(),
  );

  /// 底图重试：换 key 强制重建 TileLayer（失败的瓦片会留在内存里，不换 key 不会重下）
  int _tileEpoch = 0;
  int _tileFails = 0;
  String _tileError = '';
  bool _tileWarned = false;

  /// 照片条：**3 行**网格、纵向滚动，跟随当前帧
  final ScrollController _stripCtl = ScrollController();
  static const int _stripRows = 3;
  static const double _stripGap = 6;

  /// 网格几何由 `LayoutBuilder` 在 build 里算出，`_syncStrip` 用它算「第几行」
  int _stripCols = 0;
  double _stripRowExtent = 0;

  /// 帧还没取完时留着游标，照片条末尾给一个「加载更多」
  String? _framesCursor;
  bool _loadingMore = false;

  /// 整趟的「按时刻可寻址」轨迹：载入时算一次（WGS→GCJ 也只转这一次），
  /// 播放中每 100ms 只做一次二分 + 切片，不重新投影。
  TripTrail? _trail;

  /// 全程路线（静态，一条折线；不随进度变化）
  List<LatLng> _allPoints = const <LatLng>[];

  /// 地图上的照片点（同一站/同一坐标聚合，封面上显示小缩略图）
  List<JourneyPhotoPoint> _photoPoints = const <JourneyPhotoPoint>[];

  GeoPoint _projectGeo(double lat, double lng) {
    final (gLat, gLng) = wgsToGcj(lat, lng);
    return GeoPoint(gLat, gLng);
  }

  /// 镜头节流：1s 内最多追一次，否则每帧 move 会一直抖
  DateTime _lastFollow = DateTime.fromMillisecondsSinceEpoch(0);

  /// 这页里做过的纠正（改名 / 隐藏 / 站改名），回列表时据此提示刷新
  bool _changed = false;

  /// 改名后就地换标题，不整页重载（重载会把播放进度清掉）
  String? _title;

  ApiClient get _client => ApiSession.instance.client;
  MediaUrls get _media => MediaUrls(ApiSession.instance.baseUrl);

  @override
  void initState() {
    super.initState();
    _load();
  }

  @override
  void dispose() {
    _player?.removeListener(_onPlayer);
    _player?.dispose();
    _stripCtl.dispose();
    super.dispose();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final detail = await _client.photoJourneyTrip(id: widget.tripId);
      final frames = <PhotoJourneyFrame>[];
      String? cursor;
      // 照片条要「能翻」，所以比旧版（3 页 600 帧）多拉一些：6 页 1200 帧。
      // 再多的行程（一趟几千张）走照片条末尾的「加载更多」，不堵首屏。
      for (var page = 0; page < 6; page += 1) {
        final res = await _client.photoJourneyFrames(
          id: widget.tripId,
          cursor: cursor,
          limit: 200,
        );
        frames.addAll(res.items);
        cursor = res.nextCursor;
        if (cursor == null || cursor.isEmpty) break;
      }
      if (!mounted) return;
      _player?.removeListener(_onPlayer);
      _player?.dispose();
      final trail = TripTrail(
        stops: detail.stops,
        legs: detail.legs,
        project: _projectGeo,
      );
      final route = buildJourneyRoute(
        stops: detail.stops,
        legs: detail.legs,
        project: _projectGeo,
      );
      final allPoints = <LatLng>[for (final p in route) LatLng(p.lat, p.lng)];
      final photoPoints = groupJourneyPhotos(
        frames: frames,
        stops: detail.stops,
        project: _projectGeo,
      );
      final player = JourneyPlayer(detail: detail, frames: frames)
        ..addListener(_onPlayer);
      setState(() {
        _detail = detail;
        _player = player;
        _trail = trail;
        _allPoints = allPoints;
        _photoPoints = photoPoints;
        _framesCursor = (cursor == null || cursor.isEmpty) ? null : cursor;
        _title = detail.trip.title;
        _loading = false;
      });
      _focusOnCurrent();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  void _onPlayer() {
    if (!mounted) return;
    setState(() {});
    _followIfNeeded();
    _syncStrip();
  }

  /// 当前位置（含段内插值）。拿不到就退回当前帧 GPS。
  LatLng? _currentPoint([JourneyPlayer? source]) {
    final player = source ?? _player;
    if (player == null) return null;
    final at = player.frame?.at ?? player.detail.trip.startAt;
    final pos = _trail?.at(at).position;
    if (pos != null) return LatLng(pos.lat, pos.lng);
    final frame = player.frame;
    if (frame?.latitude != null && frame?.longitude != null) {
      return _point(frame!.latitude!, frame.longitude!);
    }
    return null;
  }

  /// 硬聚焦：只在「刚进页面」和「用户点了某张照片 / 拖了进度条」时调用。
  ///
  /// 播放过程中**不**改镜头（位置只在气泡要出画面时才追）；
  /// 用户点照片/拖进度条时也只移动中心，**保持当前缩放大小不变**。
  void _focusOnCurrent() {
    if (!_mapReady) return;
    final player = _player;
    if (player == null) return;
    final point = _currentPoint(player);
    if (point == null) return;
    _lastFollow = DateTime.now();
    try {
      final current = _map.camera.zoom;
      _map.move(point, current == 0 ? _focusZoom : current);
    } catch (_) {
      // 地图还没 layout 完就 move 会抛，下一次跟随再试
    }
  }

  /// 气泡要出画面才追：1.2s 最多一次，且**不改缩放**
  void _followIfNeeded() {
    if (!_mapReady) return;
    final player = _player;
    if (player == null) return;
    final now = DateTime.now();
    if (now.difference(_lastFollow) < const Duration(milliseconds: 1200)) {
      return;
    }
    final point = _currentPoint(player);
    if (point == null) return;
    _lastFollow = now;
    try {
      final bounds = _map.camera.visibleBounds;
      final latPad = (bounds.north - bounds.south) * 0.12;
      final lngPad = (bounds.east - bounds.west) * 0.12;
      final inside =
          point.latitude > bounds.south + latPad &&
          point.latitude < bounds.north - latPad &&
          point.longitude > bounds.west + lngPad &&
          point.longitude < bounds.east - lngPad;
      if (inside) return;
      _map.move(point, _map.camera.zoom);
    } catch (_) {
      // 相机还没就绪：下一次再试
    }
  }

  /// 点照片条：暂停 + 跳到那一帧 + 地图只平移镜头（不改缩放）
  void _selectFrame(int index) {
    final player = _player;
    if (player == null) return;
    player.pause();
    player.seekToFrame(index);
    _focusOnCurrent();
    _syncStrip(force: true);
  }

  Widget _photoPointMarker(JourneyPhotoPoint pt) {
    final player = _player;
    final currentId = player?.frame?.id;
    final active = currentId != null && pt.frames.any((f) => f.id == currentId);
    final scheme = Theme.of(context).colorScheme;
    const size = 32.0;
    return GestureDetector(
      behavior: HitTestBehavior.opaque,
      onTap: () => _onPhotoPointTap(pt),
      child: Stack(
        clipBehavior: Clip.none,
        alignment: Alignment.center,
        children: [
          Container(
            width: size,
            height: size,
            decoration: BoxDecoration(
              shape: BoxShape.circle,
              border: Border.all(
                color: active ? scheme.primary : Colors.white,
                width: active ? 3 : 2,
              ),
              boxShadow: const [
                BoxShadow(color: Colors.black38, blurRadius: 4),
              ],
            ),
            clipBehavior: Clip.antiAlias,
            child: NasCoverImage(
              url: _media.thumbnail(pt.cover.path, size: 320),
              headers: ApiSession.instance.authHeaders,
              // 和照片条共用同一张 240px 缩略图（同一 URL + 同一 cacheWidth），
              // 不再单独生成 96px 一套，地图点和照片条只下载/解码一次。
              cacheWidth: 240,
              borderRadius: size / 2,
              icon: Icons.photo_outlined,
            ),
          ),
          if (pt.count > 1)
            Positioned(
              right: 0,
              bottom: 0,
              child: Container(
                padding: const EdgeInsets.symmetric(horizontal: 4, vertical: 1),
                decoration: BoxDecoration(
                  color: Colors.black.withValues(alpha: 0.72),
                  borderRadius: BorderRadius.circular(8),
                ),
                child: Text(
                  '${pt.count}',
                  style: const TextStyle(
                    fontSize: 9,
                    color: Colors.white,
                    fontWeight: FontWeight.w600,
                    height: 1.1,
                  ),
                ),
              ),
            ),
        ],
      ),
    );
  }

  /// 点地图上的照片点：直接跳到该点的第一张（按时间最早的那张），
  /// 由 `_selectFrame` 同步大图、进度条、地图镜头和下方照片条的选中焦点；不弹小窗。
  void _onPhotoPointTap(JourneyPhotoPoint pt) {
    if (_player == null) return;
    _seekToFrameId(pt.cover.id);
  }

  void _seekToFrameId(String id) {
    final player = _player;
    if (player == null) return;
    final idx = player.frames.indexWhere((f) => f.id == id);
    if (idx >= 0) _selectFrame(idx);
  }

  /// 照片条跟随当前帧：只有「当前那张跑出可视范围」才滚，不跟用户的手抢。
  ///
  /// 照片条是 3 行网格（`_stripRows`），所以「纵向位置」= 当前帧所在行。
  void _syncStrip({bool force = false}) {
    if (!_stripCtl.hasClients) return;
    final player = _player;
    if (player == null) return;
    final cols = _stripCols;
    final rowExtent = _stripRowExtent;
    if (cols <= 0 || rowExtent <= 0) return;
    final row = player.frameIndex ~/ cols;
    final target =
        (row * rowExtent) -
        (_stripCtl.position.viewportDimension - rowExtent) / 2;
    final clamped = target.clamp(0.0, _stripCtl.position.maxScrollExtent);
    if (!force && (clamped - _stripCtl.offset).abs() < rowExtent * 0.9) return;
    final delta = (clamped - _stripCtl.offset).abs();
    // 点远处照片点/拖进度条时跨很多行：直接跳过去，不要 animateTo
    // 扫过中间每一行（会一路触发中间所有缩略图请求，点一下卡好几秒）。
    if (force && delta > rowExtent * 2) {
      _stripCtl.jumpTo(clamped);
      return;
    }
    _stripCtl.animateTo(
      clamped,
      duration: const Duration(milliseconds: 220),
      curve: Curves.easeOut,
    );
  }

  /// 帧没取完时继续往后拉一页（照片条末尾的「加载更多」）
  Future<void> _loadMoreFrames() async {
    final cursor = _framesCursor;
    final player = _player;
    if (cursor == null || player == null || _loadingMore) return;
    setState(() => _loadingMore = true);
    try {
      final res = await _client.photoJourneyFrames(
        id: widget.tripId,
        cursor: cursor,
        limit: 200,
      );
      if (!mounted) return;
      // 播放器持有的是同一份 frames（可追加），追加后按当前帧号回填进度，
      // 用户正在看的那张不会因为「帧变多」而跳走。
      player.appendFrames(res.items);
      setState(() {
        _framesCursor = (res.nextCursor == null || res.nextCursor!.isEmpty)
            ? null
            : res.nextCursor;
        _loadingMore = false;
        final detail = _detail;
        if (detail != null) {
          _photoPoints = groupJourneyPhotos(
            frames: player.frames,
            stops: detail.stops,
            project: _projectGeo,
          );
        }
      });
    } catch (_) {
      if (mounted) setState(() => _loadingMore = false);
    }
  }

  /// 瓦片失败：只记一次到客户端日志，同时把首条错误留在页面上（debug 角标用）
  void _onTileError(TileImage tile, Object error, StackTrace? stack) {
    _tileFails += 1;
    _tileError = '$error';
    if (_tileWarned) {
      // 不要每张失败瓦片都 setState：缩放时可能连续失败几十张，
      // 整页重建会不停重算语义树，也会拖慢地图交互。
      return;
    }
    _tileWarned = true;
    ClientLogger.instance.warn(
      'photo tile failed: z=${tile.coordinates.z} x=${tile.coordinates.x} y=${tile.coordinates.y} $error',
      route: 'photo.journey.map',
    );
    if (mounted) setState(() {});
  }

  void _retryTiles() {
    setState(() {
      _tileEpoch += 1;
      _tileFails = 0;
      _tileError = '';
      _tileWarned = false;
    });
  }

  /// 照片是 WGS-84，内核代理的默认底图是高德（GCJ-02）。
  /// P0 固定默认底图（没读用户的底图选择），所以这里恒定做一次转换；
  /// 偏移量 100~500 m，不转会出现「点在路对面」。
  LatLng _point(double lat, double lng) {
    final (gLat, gLng) = wgsToGcj(lat, lng);
    return LatLng(gLat, gLng);
  }

  @override
  Widget build(BuildContext context) {
    final title =
        _title ??
        _detail?.trip.title ??
        widget.trip?.title ??
        tr('photo.journey.title');
    return PopScope(
      // 返回时把「这一页改过东西」带回去：列表据此决定要不要重拉（比无条件重拉更省一次请求）
      canPop: false,
      onPopInvokedWithResult: (didPop, result) {
        if (didPop) return;
        Navigator.of(context).pop(_changed);
      },
      child: Scaffold(
        appBar: AppBar(
          title: Text(title, maxLines: 1, overflow: TextOverflow.ellipsis),
          actions: [
            if (_detail != null)
              Padding(
                padding: const EdgeInsets.only(right: NasTokens.spaceSm),
                child: Center(
                  child: Text(
                    _subtitleOf(_detail!.trip),
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ),
              ),
            if (_detail != null) _tripMenu(),
          ],
        ),
        body: _loading
            ? const NasLoading()
            : _error != null
            ? NasErrorState(
                message: tr('photo.journey.error.load', {'error': _error!}),
                onRetry: _load,
                retryText: tr('photo.journey.retry'),
              )
            : _body(),
      ),
    );
  }

  /// 一趟级别的纠错（设计稿 ⑨.1）：改名 / 隐藏 / 从当前位置拆开
  Widget _tripMenu() {
    final hidden = _detail?.trip.hidden ?? false;
    return PopupMenuButton<String>(
      tooltip: tr('photo.journey.action.more'),
      onSelected: (v) {
        switch (v) {
          case 'rename':
            _renameTrip();
            break;
          case 'hide':
          case 'unhide':
            _toggleHide();
            break;
          case 'split':
            _splitHere();
            break;
        }
      },
      itemBuilder: (context) => [
        PopupMenuItem(
          value: 'rename',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.drive_file_rename_outline, size: 18),
            title: Text(tr('photo.journey.action.rename')),
          ),
        ),
        PopupMenuItem(
          value: hidden ? 'unhide' : 'hide',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: Icon(
              hidden
                  ? Icons.visibility_outlined
                  : Icons.visibility_off_outlined,
              size: 18,
            ),
            title: Text(
              hidden
                  ? tr('photo.journey.action.unhide')
                  : tr('photo.journey.action.hide'),
            ),
          ),
        ),
        PopupMenuItem(
          value: 'split',
          child: ListTile(
            dense: true,
            contentPadding: EdgeInsets.zero,
            leading: const Icon(Icons.content_cut, size: 18),
            title: Text(tr('photo.journey.action.split')),
            subtitle: Text(
              tr('photo.journey.split.hint'),
              style: const TextStyle(fontSize: 11),
            ),
          ),
        ),
      ],
    );
  }

  Future<void> _renameTrip() async {
    final trip = _detail?.trip;
    if (trip == null) return;
    final name = await _askText(
      title: tr('photo.journey.rename.title'),
      hint: tr('photo.journey.rename.hint'),
      initial: trip.title,
    );
    if (name == null || name.trim().isEmpty || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    final clean = name.trim();
    try {
      await _client.photoJourneyRename(
        id: trip.id,
        body: PhotoJourneyRenameBody(title: clean),
      );
      _changed = true;
      // 就地换标题：不重拉，播放进度和地图视野都留着
      if (mounted) setState(() => _title = clean);
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.rename.done'), icon: true);
      }
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.error.write', {'error': '$e'}),
          error: true,
        );
      }
    }
  }

  Future<void> _toggleHide() async {
    final trip = _detail?.trip;
    if (trip == null) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      await _client.photoJourneyHide(
        id: trip.id,
        body: PhotoJourneyHideBody(hidden: !trip.hidden),
      );
      _changed = true;
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          trip.hidden
              ? tr('photo.journey.action.unhide')
              : tr('photo.journey.hidden.badge'),
          icon: true,
        );
      }
      await _load();
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.error.write', {'error': '$e'}),
          error: true,
        );
      }
    }
  }

  /// 拆开：用「当前播放/拖动到的时刻」当刀口 —— 用户在时间轴上看到哪就拆哪
  Future<void> _splitHere() async {
    final detail = _detail;
    final player = _player;
    if (detail == null || player == null) return;
    final at =
        player.frame?.at ?? (detail.trip.startAt + detail.trip.endAt) ~/ 2;
    final ok = await NasConfirmDialog.show(
      context,
      title: tr('photo.journey.split.title'),
      message: '${tr('photo.journey.split.hint')}\n\n$_date(at)',
      confirmText: tr('photo.journey.action.split'),
      cancelText: tr('photo.journey.action.cancel'),
    );
    if (!ok || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      await _client.photoJourneySplit(
        id: detail.trip.id,
        body: PhotoJourneySplitBody(at: at),
      );
      _changed = true;
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.split.done'), icon: true);
      }
      if (!mounted) return;
      // 拆完前半段沿用原 id，回列表让两段都重新铺出来
      Navigator.of(context).pop(true);
    } on ApiError {
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.split.failed'),
          error: true,
        );
      }
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.error.write', {'error': '$e'}),
          error: true,
        );
      }
    }
  }

  Future<void> _renameStop(PhotoJourneyStop stop) async {
    final tripId = _detail?.trip.id;
    if (tripId == null) return;
    final name = await _askText(
      title: tr('photo.journey.stop.renameTitle'),
      hint: tr('photo.journey.rename.hint'),
      initial: stop.name,
    );
    if (name == null || name.trim().isEmpty || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      await _client.photoJourneyRenameStop(
        id: tripId,
        stopId: stop.id,
        body: PhotoJourneyStopRenameBody(name: name.trim()),
      );
      _changed = true;
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.stop.renamed'),
          icon: true,
        );
      }
      await _load();
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          tr('photo.journey.error.write', {'error': '$e'}),
          error: true,
        );
      }
    }
  }

  /// 站块小卡：站名、到达/离开、张数、改名入口。
  /// 点按在时间轴上是「跳到这一刻」，所以这里挂在长按上，不抢播放入口。
  Future<void> _showStopSheet(PhotoJourneyStop stop) async {
    await showModalBottomSheet<void>(
      context: context,
      showDragHandle: true,
      builder: (ctx) => SafeArea(
        child: Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceLg,
            0,
            NasTokens.spaceLg,
            NasTokens.spaceLg,
          ),
          child: Column(
            mainAxisSize: MainAxisSize.min,
            crossAxisAlignment: CrossAxisAlignment.start,
            children: [
              Text(stop.name, style: Theme.of(ctx).textTheme.titleMedium),
              const SizedBox(height: NasTokens.spaceXs),
              Text(
                '${_date(stop.arriveAt)} → ${_date(stop.leaveAt)} · '
                '${tr('photo.journey.photos')} ${stop.photoCount}'
                '${stop.inferred ? ' · ${tr('photo.journey.inferred')}' : ''}',
                style: TextStyle(
                  fontSize: NasTokens.fontCaption,
                  color: ctx.nasTextSecondary,
                ),
              ),
              const SizedBox(height: NasTokens.spaceMd),
              Row(
                children: [
                  FilledButton.tonalIcon(
                    onPressed: () {
                      Navigator.pop(ctx);
                      _renameStop(stop);
                    },
                    icon: const Icon(Icons.drive_file_rename_outline, size: 18),
                    label: Text(tr('photo.journey.stop.renameTitle')),
                  ),
                  const SizedBox(width: NasTokens.spaceSm),
                  TextButton(
                    onPressed: () {
                      Navigator.pop(ctx);
                      _player?.seek(stop.arriveAt.toDouble());
                    },
                    child: Text(tr('photo.journey.tapHint')),
                  ),
                ],
              ),
            ],
          ),
        ),
      ),
    );
  }

  Future<String?> _askText({
    required String title,
    required String hint,
    required String initial,
  }) {
    final controller = TextEditingController(text: initial);
    return showDialog<String>(
      context: context,
      builder: (ctx) => AlertDialog(
        title: Text(title),
        content: TextField(
          controller: controller,
          autofocus: true,
          maxLength: 60,
          decoration: InputDecoration(hintText: hint),
          onSubmitted: (v) => Navigator.pop(ctx, v),
        ),
        actions: [
          TextButton(
            onPressed: () => Navigator.pop(ctx),
            child: Text(tr('photo.journey.action.cancel')),
          ),
          FilledButton(
            onPressed: () => Navigator.pop(ctx, controller.text),
            child: Text(tr('photo.journey.action.save')),
          ),
        ],
      ),
    );
  }

  String _subtitleOf(PhotoJourneyTripSummary t) {
    final span = t.days <= 1
        ? tr('photo.journey.oneDay')
        : tr('photo.journey.daysNights', {
            'days': '${t.days}',
            'nights': '${t.nights}',
          });
    return '$span · ${t.km.toStringAsFixed(1)} km · ${tr('photo.journey.photos', {'count': '${t.photoCount}'})}';
  }

  Widget _body() {
    final player = _player;
    final detail = _detail;
    if (player == null || detail == null) return const SizedBox.shrink();
    return LayoutBuilder(
      builder: (context, box) {
        final wide = box.maxWidth >= 1000;
        // 左列：上=地图、下=照片条（点哪张 → 右侧大图 + 进度 + 地图一起对齐）。
        // 照片条是 3 行网格，高度至少要放得下 3 个能看清的格子（≈56px 一格），
        // 所以按可用高度给到 46%、下限 176/148，上限 260 免得地图被挤没了。
        final left = LayoutBuilder(
          builder: (context, lb) {
            final stripHeight = (lb.maxHeight * 0.46).clamp(
              wide ? 176.0 : 148.0,
              260.0,
            );
            return Column(
              children: [
                Expanded(child: _mapView(detail, wide)),
                SizedBox(height: stripHeight, child: _filmStrip(player)),
              ],
            );
          },
        );
        final side = Column(
          children: [
            Expanded(child: _stage(player)),
            _timeline(player, detail),
            _controls(player),
          ],
        );
        if (wide) {
          return Row(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Expanded(flex: 11, child: left),
              const VerticalDivider(width: 1),
              Expanded(flex: 9, child: side),
            ],
          );
        }
        return Column(
          children: [
            // 窄屏：地图 + 3 行照片条占 42%（照片条单独就要 148，34% 会把地图压成一条）
            SizedBox(height: box.maxHeight * 0.42, child: left),
            Expanded(child: side),
          ],
        );
      },
    );
  }

  Widget _mapView(PhotoJourneyTripDetail detail, bool wide) {
    final stops = detail.stops;
    final all = _allPoints;
    return Stack(
      children: [
        Positioned.fill(child: _mapWidget(stops, all)),
        // 仅 debug 且瓦片真失败时才把状态摊在脸上（`fail=n · <首条错误>`）。
        // 正常出图时这行完全不出现，免得挡住地图。
        if (kDebugMode && _tileFails > 0)
          Positioned(
            left: 8,
            top: 8,
            child: IgnorePointer(
              child: Text(
                _tilesDebug(),
                maxLines: 2,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(
                  fontSize: 10,
                  color: Colors.black54,
                  height: 1.2,
                ),
              ),
            ),
          ),
        if (_tileFails >= 3)
          Positioned(
            right: 12,
            bottom: 12,
            child: Material(
              color: Colors.black.withValues(alpha: 0.72),
              borderRadius: BorderRadius.circular(18),
              child: InkWell(
                borderRadius: BorderRadius.circular(18),
                onTap: _retryTiles,
                child: Padding(
                  padding: const EdgeInsets.symmetric(
                    horizontal: 12,
                    vertical: 8,
                  ),
                  child: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      const Icon(
                        Icons.layers_clear_outlined,
                        size: 14,
                        color: Colors.white70,
                      ),
                      const SizedBox(width: 6),
                      Text(
                        tr('photo.journey.tile.failed'),
                        style: const TextStyle(
                          fontSize: 11,
                          color: Colors.white70,
                        ),
                      ),
                      const SizedBox(width: 8),
                      Text(
                        tr('photo.journey.tile.retry'),
                        style: TextStyle(
                          fontSize: 11,
                          color: Theme.of(context).colorScheme.primary,
                          fontWeight: FontWeight.w600,
                        ),
                      ),
                    ],
                  ),
                ),
              ),
            ),
          ),
      ],
    );
  }

  /// 逼底图铺一次瓦片（安全网）。
  ///
  /// flutter_map 是**事件驱动**的：图层只在收到相机事件（移动/缩放/改尺寸）时才去
  /// 算可视瓦片范围、调 `provider.getImage`。这版为了别把瓦片刷爆，把镜头钉死在
  /// `_focusZoom`、只在进场和点照片时跳一次；万一首帧那次跳转落在图层订阅建立之前，
  /// 之后相机一动不动，图层就整个生命周期不请求瓦片 —— 画面「一片灰 + 只有路线」。
  ///
  /// 换一次 key 让图层以「已经就绪的相机」重建：新 State 在 `didChangeDependencies`
  /// 里必然 `_loadAndPruneInVisibleBounds` 一次。只在真的一张都没请求过时才做
  /// （最多试 3 次），避免每次点照片都重下整屏。
  void _ensureTilesLoaded({int attempt = 0}) {
    if (!mounted || attempt > 2) return;
    if (attempt == 0 && _tileProvider.requested > 0) return;
    Future<void>.delayed(Duration(milliseconds: attempt == 0 ? 250 : 1200), () {
      if (!mounted || _tileProvider.requested > 0) return;
      setState(() => _tileEpoch += 1);
      _ensureTilesLoaded(attempt: attempt + 1);
    });
  }

  /// 底图诊断串（仅 debug 且异常时显示在地图左上角）
  String _tilesDebug() {
    final b = StringBuffer(
      'tiles req=${_tileProvider.requested} fail=$_tileFails',
    );
    try {
      final c = _map.camera;
      b.write(' · z=${c.zoom.toStringAsFixed(2)}');
      b.write(
        ' · ${c.nonRotatedSize.width.toStringAsFixed(0)}x'
        '${c.nonRotatedSize.height.toStringAsFixed(0)}',
      );
    } catch (e) {
      b.write(' · camera unattached');
    }
    if (_tileError.isNotEmpty) b.write(' · ${_tileError.split('\n').first}');
    return b.toString();
  }

  Widget _mapWidget(List<PhotoJourneyStop> stops, List<LatLng> all) {
    final player = _player!;
    // 缩放时地图上的缩略图点和站会大量进出视野。Flutter 3.47 Windows 的
    // 辅助功能 HitTestSync 在语义子树快速增删时会踩到已失效的子节点
    // delegate（flutter_windows.dll+0xfa13 原生崩溃）；地图是纯视觉层，
    // 关掉语义树规避，照片条仍保留完整可访问性。
    return ExcludeSemantics(
      child: FlutterMap(
        mapController: _map,
        options: MapOptions(
          initialCenter: all.isEmpty ? const LatLng(34, 108) : all.first,
          // 直接落在细节层：先给 8 级概览再跳 12 级，会先下载一批 z=8 的「父瓦片」，
          // 它们没被剪掉时会以 16 倍放大盖在 z=12 上面（看到的就是一片糊）。
          initialZoom: _focusZoom,
          minZoom: 2,
          maxZoom: 18,
          interactionOptions: const InteractionOptions(
            flags: InteractiveFlag.all & ~InteractiveFlag.rotate,
          ),
          onMapReady: () {
            _mapReady = true;
            _focusOnCurrent();
            _ensureTilesLoaded();
          },
        ),
        children: [
          TileLayer(
            // 重试时换 key：失败瓦片会留在内存里，不换 key 不会重新下载
            key: ValueKey('tiles-$_tileEpoch'),
            urlTemplate: tileProxyTemplate(withToken: true),
            tileProvider: _tileProvider,
            userAgentPackageName: 'com.colanas.os',
            maxNativeZoom: 18,
            // 失败瓦片滚出视野就清掉，下次移回来能重试（默认 none = 一直记着失败）
            evictErrorTileStrategy:
                EvictErrorTileStrategy.notVisibleRespectMargin,
            errorTileCallback: _onTileError,
          ),
          if (all.length > 1)
            PolylineLayer(
              polylines: [
                // 整趟只画一条静态路线：拖进度条 / 播放都不会改变它的形状
                Polyline(
                  points: all,
                  strokeWidth: 3.5,
                  color: Theme.of(context).colorScheme.primary,
                  borderStrokeWidth: 1.5,
                  borderColor: Colors.black26,
                ),
              ],
            ),
          MarkerLayer(
            markers: [
              for (final s in stops)
                Marker(
                  point: _point(s.latitude, s.longitude),
                  width: player.currentStop?.id == s.id ? 22 : 12,
                  height: player.currentStop?.id == s.id ? 22 : 12,
                  child: Container(
                    decoration: BoxDecoration(
                      shape: BoxShape.circle,
                      color: player.currentStop?.id == s.id
                          ? Theme.of(context).colorScheme.primary
                          : Colors.white70,
                      border: Border.all(color: Colors.black45, width: 1),
                    ),
                  ),
                ),
              // 有照片的点：小缩略图（同点聚合，多张显示数量角标），点它直接跳到该点第一张
              for (final pt in _photoPoints)
                Marker(
                  point: LatLng(pt.position.lat, pt.position.lng),
                  width: 44,
                  height: 44,
                  child: _photoPointMarker(pt),
                ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _stage(JourneyPlayer player) {
    final frame = player.frame;
    return Stack(
      children: [
        Positioned.fill(
          child: frame == null
              ? Center(child: Text(tr('photo.journey.empty')))
              : NasCoverImage(
                  url: _media.thumbnail(frame.path, size: 1024),
                  headers: ApiSession.instance.authHeaders,
                  cacheWidth: 1024,
                  borderRadius: 0,
                  icon: Icons.broken_image_outlined,
                ),
        ),
        // 底部信息条：时间 · 地点 · 第几站
        Positioned(
          left: 0,
          right: 0,
          bottom: 0,
          child: Container(
            padding: const EdgeInsets.fromLTRB(14, 10, 14, 10),
            color: Colors.black54,
            child: Row(
              children: [
                Expanded(
                  child: Text(
                    frame == null
                        ? ''
                        : '${_date(frame.at)} · ${frame.placeName.isEmpty ? tr('photo.journey.mode.unknown') : frame.placeName}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 12, color: Colors.white),
                  ),
                ),
                if (frame?.inferred == true)
                  Padding(
                    padding: const EdgeInsets.only(left: 8),
                    child: Container(
                      padding: const EdgeInsets.symmetric(
                        horizontal: 6,
                        vertical: 2,
                      ),
                      decoration: BoxDecoration(
                        color: Colors.white24,
                        borderRadius: BorderRadius.circular(6),
                      ),
                      child: Text(
                        tr('photo.journey.inferred'),
                        style: const TextStyle(
                          fontSize: 10,
                          color: Colors.white,
                        ),
                      ),
                    ),
                  ),
                const SizedBox(width: 8),
                Text(
                  '${player.frameIndex + 1}/${player.totalFrames}',
                  style: const TextStyle(fontSize: 11, color: Colors.white70),
                ),
              ],
            ),
          ),
        ),
        if (player.ended)
          Positioned.fill(
            child: Container(
              color: Colors.black.withValues(alpha: 0.55),
              // 手机竖屏时照片区只有 ~250px 高，总结卡可能比它高，
              // 所以套一层滚动，宁可滚也不要溢出。
              child: Center(
                child: SingleChildScrollView(child: _summaryCard(player)),
              ),
            ),
          ),
      ],
    );
  }

  /// 结尾总结卡（⑥.6）：只讲这一趟「值多少」，不再堆按钮
  Widget _summaryCard(JourneyPlayer player) {
    final trip = player.detail.trip;
    final longest = _longestLeg();
    final top = _topStop();
    return Container(
      margin: const EdgeInsets.all(NasTokens.spaceLg),
      padding: const EdgeInsets.all(18),
      constraints: const BoxConstraints(maxWidth: 420),
      decoration: BoxDecoration(
        color: context.nasStyle.panelColor,
        borderRadius: BorderRadius.circular(16),
        border: Border.all(color: context.nasStyle.panelBorderColor),
      ),
      child: Column(
        mainAxisSize: MainAxisSize.min,
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Text(
            tr('photo.journey.summary.title'),
            style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
          ),
          const SizedBox(height: 12),
          Row(
            children: [
              _big(trip.km.toStringAsFixed(0), 'km'),
              const SizedBox(width: 18),
              _big(
                '${trip.days}',
                trip.days <= 1
                    ? tr('photo.journey.oneDay')
                    : tr('photo.journey.daysNights', {
                        'days': '${trip.days}',
                        'nights': '${trip.nights}',
                      }),
              ),
              const SizedBox(width: 18),
              _big('${trip.stopCount}', tr('photo.journey.stopsLabel')),
            ],
          ),
          const SizedBox(height: 14),
          if (longest != null)
            Text(
              '${tr('photo.journey.summary.longest')}  $longest',
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            ),
          if (top != null) ...[
            const SizedBox(height: 4),
            Text(
              '${tr('photo.journey.summary.topPlace')}  $top',
              style: TextStyle(fontSize: 12, color: context.nasTextSecondary),
            ),
          ],
          const SizedBox(height: 14),
          Row(
            children: [
              FilledButton.tonalIcon(
                onPressed: player.restart,
                icon: const Icon(Icons.replay, size: 16),
                label: Text(tr('photo.journey.summary.again')),
              ),
              const SizedBox(width: 8),
              TextButton(
                onPressed: () => player.seek(1),
                child: Text(tr('photo.journey.replay')),
              ),
            ],
          ),
        ],
      ),
    );
  }

  Widget _big(String value, String label) {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        Text(
          value,
          style: const TextStyle(
            fontSize: 26,
            fontWeight: FontWeight.w700,
            height: 1.1,
          ),
        ),
        Text(
          label,
          style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
        ),
      ],
    );
  }

  String? _longestLeg() {
    final detail = _detail;
    if (detail == null || detail.legs.isEmpty) return null;
    final leg = detail.legs.reduce((a, b) => a.km >= b.km ? a : b);
    final from = _stopName(leg.fromStopId);
    final to = _stopName(leg.toStopId);
    final mode = journeyModeLabel(leg.mode);
    return '$from → $to ${leg.km.toStringAsFixed(0)} km · $mode';
  }

  String? _topStop() {
    final detail = _detail;
    if (detail == null || detail.stops.isEmpty) return null;
    final stop = detail.stops.reduce(
      (a, b) => a.photoCount >= b.photoCount ? a : b,
    );
    final name = stop.name.isEmpty
        ? tr('photo.journey.stopIndex', {'index': '${stop.seq}'})
        : stop.name;
    return '$name ${tr('photo.journey.photos', {'count': '${stop.photoCount}'})}';
  }

  String _stopName(String id) {
    for (final s in _detail?.stops ?? const <PhotoJourneyStop>[]) {
      if (s.id == id) {
        return s.name.isEmpty
            ? tr('photo.journey.stopIndex', {'index': '${s.seq}'})
            : s.name;
      }
    }
    return '';
  }

  /// 照片条：左列下半的**3 行**缩略图网格，纵向滚动。
  ///
  /// 每一格都是「回放的一帧」：点它 = 暂停 + 大图切过去 + 进度游标和地图气泡一起
  /// 跳过去。播放时当前张所在的行会自动滚到可视区中间。
  ///
  /// 为什么从单行横滑改成 3 行纵滑：单行时一屏只看得见 5~6 张，11 张的行程也要来回
  /// 横拖；3 行 × 宽度能放的列数，一屏就把整趟摊开，滚轮/触控板上下滚也顺手。
  Widget _filmStrip(JourneyPlayer player) {
    final frames = player.frames;
    final hasMore = _framesCursor != null;
    final label = TextStyle(fontSize: 11, color: context.nasTextSecondary);
    return DecoratedBox(
      decoration: BoxDecoration(
        border: Border(
          top: BorderSide(color: context.nasStyle.panelBorderColor),
        ),
      ),
      child: Column(
        children: [
          SizedBox(
            height: 26,
            child: Padding(
              padding: const EdgeInsets.symmetric(horizontal: 12),
              child: Row(
                children: [
                  Text(
                    tr('photo.journey.frames.title'),
                    style: label.copyWith(fontWeight: FontWeight.w600),
                  ),
                  const SizedBox(width: 8),
                  Text(
                    '${frames.isEmpty ? 0 : player.frameIndex + 1}/${frames.length}',
                    style: label,
                  ),
                  const Spacer(),
                  if (hasMore)
                    _loadingMore
                        ? const SizedBox(
                            width: 12,
                            height: 12,
                            child: CircularProgressIndicator(strokeWidth: 2),
                          )
                        : InkWell(
                            onTap: _loadMoreFrames,
                            child: Padding(
                              padding: const EdgeInsets.symmetric(
                                horizontal: 6,
                                vertical: 2,
                              ),
                              child: Text(
                                tr('photo.journey.frames.loadMore'),
                                style: label.copyWith(
                                  color: Theme.of(context).colorScheme.primary,
                                ),
                              ),
                            ),
                          ),
                ],
              ),
            ),
          ),
          Expanded(
            child: frames.isEmpty
                ? Center(child: Text(tr('photo.journey.empty'), style: label))
                : LayoutBuilder(
                    builder: (context, box) {
                      // 行高由「3 行 + 2 个行间距」从可视高度里均分出来，格子是正方形，
                      // 列数由宽度反推 —— 宽屏一格能到 60px，窄屏自动缩到 40px 上下。
                      const vPad = 10.0;
                      final usableH = (box.maxHeight - vPad).clamp(
                        24.0,
                        double.infinity,
                      );
                      final itemSize =
                          ((usableH - _stripGap * (_stripRows - 1)) /
                                  _stripRows)
                              .clamp(20.0, 200.0);
                      final usableW = (box.maxWidth - 24).clamp(
                        itemSize,
                        double.infinity,
                      );
                      final cols =
                          ((usableW + _stripGap) / (itemSize + _stripGap))
                              .floor()
                              .clamp(1, 60);
                      // 首帧宽度可能还没定下来（列数会算小），几何一变就按新列数重新对位，
                      // 否则「当前帧居中」会按旧列数算出好几行之外的偏移。
                      if (_stripCols != cols ||
                          (_stripRowExtent - (itemSize + _stripGap)).abs() >
                              0.5) {
                        _stripCols = cols;
                        _stripRowExtent = itemSize + _stripGap;
                        WidgetsBinding.instance.addPostFrameCallback((_) {
                          if (mounted) _syncStrip(force: true);
                        });
                      }
                      return GridView.builder(
                        controller: _stripCtl,
                        // 只加载屏幕内 3 行的缩略图：默认 cacheExtent=250 会一次
                        // 预取上下好几行，打开一趟 185 张的旅程会瞬间打出 100+
                        // 个 240px 缩略图请求，把 ffmpeg/磁盘打满，地图瓦片和
                        // 点击切图全都跟着卡。滚动时再按需加载即可。
                        scrollCacheExtent: const ScrollCacheExtent.pixels(48),
                        padding: const EdgeInsets.fromLTRB(12, 2, 12, 8),
                        gridDelegate: SliverGridDelegateWithFixedCrossAxisCount(
                          crossAxisCount: cols,
                          mainAxisSpacing: _stripGap,
                          crossAxisSpacing: _stripGap,
                          childAspectRatio: 1,
                        ),
                        itemCount: frames.length + (hasMore ? 1 : 0),
                        itemBuilder: (context, i) => i >= frames.length
                            ? _stripMoreTile()
                            : _stripTile(player, i),
                      );
                    },
                  ),
          ),
        ],
      ),
    );
  }

  Widget _stripTile(JourneyPlayer player, int index) {
    final frame = player.frames[index];
    final selected = index == player.frameIndex;
    final primary = Theme.of(context).colorScheme.primary;
    return GestureDetector(
      onTap: () => _selectFrame(index),
      child: AnimatedContainer(
        duration: const Duration(milliseconds: 120),
        padding: const EdgeInsets.all(2),
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(8),
          border: Border.all(
            color: selected ? primary : Colors.white12,
            width: selected ? 2 : 1,
          ),
        ),
        child: ClipRRect(
          borderRadius: BorderRadius.circular(6),
          child: Stack(
            fit: StackFit.expand,
            children: [
              NasCoverImage(
                url: _media.thumbnail(frame.path, size: 320),
                headers: ApiSession.instance.authHeaders,
                cacheWidth: 240,
                borderRadius: 6,
                icon: Icons.image_outlined,
              ),
              Positioned(
                left: 0,
                right: 0,
                bottom: 0,
                child: Container(
                  color: Colors.black54,
                  padding: const EdgeInsets.symmetric(
                    horizontal: 3,
                    vertical: 1,
                  ),
                  child: Text(
                    '${index + 1} · ${_shortTime(frame.at)}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontSize: 9, color: Colors.white70),
                  ),
                ),
              ),
            ],
          ),
        ),
      ),
    );
  }

  Widget _stripMoreTile() {
    final label = TextStyle(fontSize: 10, color: context.nasTextSecondary);
    return InkWell(
      onTap: _loadMoreFrames,
      borderRadius: BorderRadius.circular(8),
      child: DecoratedBox(
        decoration: BoxDecoration(
          borderRadius: BorderRadius.circular(8),
          border: Border.all(color: Colors.white12),
        ),
        child: Column(
          mainAxisAlignment: MainAxisAlignment.center,
          children: [
            if (_loadingMore)
              const SizedBox(
                width: 14,
                height: 14,
                child: CircularProgressIndicator(strokeWidth: 2),
              )
            else
              Icon(Icons.more_horiz, size: 18, color: context.nasTextSecondary),
            const SizedBox(height: 4),
            Text(
              tr('photo.journey.frames.loadMore'),
              maxLines: 1,
              overflow: TextOverflow.ellipsis,
              style: label,
            ),
          ],
        ),
      ),
    );
  }

  /// 时间轴：站块宽度 = 该站**帧数**占全趟的比例，游标 = 当前帧位置。
  ///
  /// 以前按停留时长画：6 天里 90% 宽度被「开车 + 过夜」吃掉，景区那几十张照片挤在
  /// 几像素里点不到，而且和「按时间取帧」的播放互相打架。现在进度条、站块、照片条、
  /// 地图气泡共用同一个坐标 —— 第几帧。
  Widget _timeline(JourneyPlayer player, PhotoJourneyTripDetail detail) {
    final ranges = player.stopRanges;
    final total = player.totalFrames;
    return Padding(
      padding: const EdgeInsets.fromLTRB(14, 6, 14, 0),
      child: LayoutBuilder(
        builder: (context, box) {
          final width = box.maxWidth;
          void seekTo(Offset local) {
            // 拖动中只改进度：镜头交给 1.2s 节流的 `_followIfNeeded`，
            // 否则指针每移动一次就 move 一次，瓦片又会被整屏重下。
            player.seek((local.dx / width).clamp(0.0, 1.0));
          }

          return GestureDetector(
            behavior: HitTestBehavior.opaque,
            onTapDown: (d) => seekTo(d.localPosition),
            onHorizontalDragStart: (d) => seekTo(d.localPosition),
            onHorizontalDragUpdate: (d) => seekTo(d.localPosition),
            child: SizedBox(
              height: 26,
              child: Stack(
                children: [
                  Positioned.fill(
                    child: DecoratedBox(
                      decoration: BoxDecoration(
                        color: Colors.white10,
                        borderRadius: BorderRadius.circular(6),
                      ),
                    ),
                  ),
                  if (total > 0)
                    for (final range in ranges)
                      Positioned(
                        left: (range.first / total) * width,
                        width: (range.count / total * width).clamp(6.0, width),
                        top: 3,
                        bottom: 3,
                        // 长按站块改名：点按仍是拖动进度，不会抢手势
                        child: GestureDetector(
                          behavior: HitTestBehavior.opaque,
                          onLongPress: () {
                            final stop = _stopById(range.stopId);
                            if (stop != null) _showStopSheet(stop);
                          },
                          child: DecoratedBox(
                            decoration: BoxDecoration(
                              color:
                                  _kindColor(
                                    _stopById(range.stopId)?.kind ?? '',
                                  ).withValues(
                                    alpha:
                                        player.currentStop?.id == range.stopId
                                        ? 0.95
                                        : 0.55,
                                  ),
                              borderRadius: BorderRadius.circular(4),
                            ),
                          ),
                        ),
                      ),
                  Positioned(
                    left: (player.progress * width).clamp(0.0, width - 2),
                    top: 0,
                    bottom: 0,
                    child: Container(width: 2, color: Colors.white),
                  ),
                ],
              ),
            ),
          );
        },
      ),
    );
  }

  PhotoJourneyStop? _stopById(String id) {
    for (final s in _detail?.stops ?? const <PhotoJourneyStop>[]) {
      if (s.id == id) return s;
    }
    return null;
  }

  Color _kindColor(String kind) {
    switch (kind) {
      case 'lodging':
        return const Color(0xFF8B5CF6);
      case 'scenic':
        return const Color(0xFF34D399);
      case 'transit':
        return const Color(0xFFF59E0B);
      default:
        return const Color(0xFF2F6FED);
    }
  }

  /// 控制条：上一张 / 播放 / 下一张 · 当前进度 · **倍速滑块**（默认 1×）
  ///
  /// 以前是三颗 1×/2×/4× 的 chip：档太粗，而且「张数一多就飞快」是播放器内部按
  /// 张数偷偷缩了停留时间，用户在界面上看不出来。现在停留时间固定 1 秒/张，
  /// 快慢只由这根 0.5×~4× 的滑块决定。
  Widget _controls(JourneyPlayer player) {
    final speed = player.speed;
    final hint = TextStyle(fontSize: 11, color: context.nasTextSecondary);
    return Padding(
      padding: const EdgeInsets.fromLTRB(10, 4, 8, 10),
      child: LayoutBuilder(
        builder: (context, box) {
          // 窄屏先把「日期」和文字标签让出来，保证滑块不被挤成一条缝
          final compact = box.maxWidth < 460;
          return Row(
            children: [
              IconButton(
                tooltip: tr('photo.journey.prev'),
                onPressed: () => player.step(-1),
                icon: const Icon(Icons.skip_previous),
              ),
              IconButton.filled(
                tooltip: player.playing
                    ? tr('photo.journey.pause')
                    : tr('photo.journey.play'),
                onPressed: player.toggle,
                icon: Icon(player.playing ? Icons.pause : Icons.play_arrow),
              ),
              IconButton(
                tooltip: tr('photo.journey.next'),
                onPressed: () => player.step(1),
                icon: const Icon(Icons.skip_next),
              ),
              if (!compact) ...[
                const SizedBox(width: 4),
                Flexible(
                  child: Text(
                    player.totalFrames == 0
                        ? ''
                        : '${player.frameIndex + 1}/${player.totalFrames} · '
                              '${_date(player.frame?.at ?? 0)}',
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: hint,
                  ),
                ),
              ],
              const Spacer(),
              Icon(Icons.speed, size: 15, color: context.nasTextSecondary),
              const SizedBox(width: 2),
              Text(
                _speedLabel(speed),
                style: hint.copyWith(fontWeight: FontWeight.w600),
              ),
              SizedBox(
                width: compact ? 108 : 148,
                child: Tooltip(
                  message: tr('photo.journey.speed'),
                  child: SliderTheme(
                    data: SliderTheme.of(context).copyWith(
                      trackHeight: 3,
                      thumbShape: const RoundSliderThumbShape(
                        enabledThumbRadius: 7,
                      ),
                      overlayShape: const RoundSliderOverlayShape(
                        overlayRadius: 14,
                      ),
                    ),
                    child: Slider(
                      value: speed.clamp(_speedMin, _speedMax),
                      min: _speedMin,
                      max: _speedMax,
                      // 0.5 一档：0.5/1/1.5/2/2.5/3/3.5/4 —— 再多就滑不准也读不出
                      divisions: ((_speedMax - _speedMin) / _speedStep).round(),
                      label: _speedLabel(speed),
                      onChanged: player.setSpeed,
                    ),
                  ),
                ),
              ),
            ],
          );
        },
      ),
    );
  }

  static const double _speedMin = 0.5;
  static const double _speedMax = 4.0;
  static const double _speedStep = 0.5;

  String _speedLabel(double s) =>
      '${s == s.roundToDouble() ? s.toStringAsFixed(0) : s.toStringAsFixed(1)}×';

  String _shortTime(int sec) {
    if (sec <= 0) return '';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String p(int n) => n.toString().padLeft(2, '0');
    return '${p(d.hour)}:${p(d.minute)}';
  }

  String _date(int sec) {
    if (sec <= 0) return '-';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String p(int n) => n.toString().padLeft(2, '0');
    return '${d.month}-${p(d.day)} ${p(d.hour)}:${p(d.minute)}';
  }
}
