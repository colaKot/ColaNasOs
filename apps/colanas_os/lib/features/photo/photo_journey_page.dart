import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import '../../shell/mobile_frame.dart';
import 'journey_detail_page.dart';
import 'journey_home_dialog.dart';
import 'journey_player.dart';

/// 旅程回放 · 列表页（设计稿 ⑦）
///
/// 每张卡就是「一趟出行」，标题直接是「出发地 → 目的地」，
/// 下面是天数 / 公里 / 张数 / 地点链 —— 用户扫一眼就能认出是哪一趟。
///
/// P1 在这里补上「结果不对怎么办」：
///   - 卡片右上角 `⋯`：改名 / 隐藏（拆开在回放页里做，那里才知道「从哪一刻拆」）；
///   - 长按进多选，点选几趟相邻的出行 → 合并成一趟；
///   - 「显示已隐藏」开关：隐藏的趟默认不出现，但随时找得回来。
class PhotoJourneyPage extends StatefulWidget {
  const PhotoJourneyPage({super.key});

  @override
  State<PhotoJourneyPage> createState() => _PhotoJourneyPageState();
}

class _PhotoJourneyPageState extends State<PhotoJourneyPage> {
  bool _loading = true;
  bool _loadingMore = false;
  String? _error;
  PhotoJourneyTripList? _data;
  final List<PhotoJourneyTripSummary> _items = [];

  /// 时间窗口固定成「全部」：跨窗口的 tripId 不在同一套骨架里，翻页也会错位
  int? _from;
  int? _to;
  String? _libraryId;

  /// 与设计稿 ⑫ Q3 一致：Stop < 2 的一日往返先折起来，但给一条明确的展开入口
  int _minStops = 2;
  bool _crossCityOnly = false;
  bool _showHidden = false;
  String _sort = 'time';

  /// 多选：与全站一致，由 `NasSelectionController` 承载（nas_ui/selection.dart）
  final NasSelectionController _selection = NasSelectionController();
  bool get _selecting => _selection.active;
  Set<String> get _selected => _selection.ids;
  bool _busy = false;

  /// 手机端多选工具条通道（桌面端为 null → 用页面右下角浮层条）
  bool _bulkSyncScheduled = false;

  /// 家城市设置（null 表示还没拿到；configured=false 表示未设置）
  PhotoJourneyHome? _home;
  List<PhotoJourneyRegion>? _regions;
  int _hiddenByHome = 0;

  /// 重算状态：`lastError` 非空说明上次落库失败，现在看到的是实时计算兜底
  PhotoJourneyState? _state;

  /// 可选的来源目录（自己的 + 别人共享给我的）。只有一个目录时整条筛选栏不出现
  List<PhotoLibraryItem> _libraries = const [];
  bool _libsLoaded = false;

  /// 「有旅程因为共享被撤销而消失」的提示只弹一次，关掉后本次进入不再打扰
  bool _dropNoticeDismissed = false;

  ApiClient get _client => ApiSession.instance.client;
  MediaUrls get _media => MediaUrls(ApiSession.instance.baseUrl);

  @override
  void initState() {
    super.initState();
    _selection.addListener(_onSelectionChanged);
    _load();
  }

  @override
  void dispose() {
    _selection.removeListener(_onSelectionChanged);
    _selection.dispose();
    super.dispose();
  }

  void _onSelectionChanged() {
    if (!mounted) return;
    setState(() {});
    _scheduleBulkSync();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      // 家设置与列表一起刷新（列表的屏蔽过滤在服务端按已保存设置执行）
      try {
        _home = await _client.photoJourneyHome();
      } catch (_) {
        /* 拿不到家设置不挡列表 */
      }
      // 目录清单只在第一次进来时拉：它决定筛选条显示与否，失败也不该挡住列表
      if (!_libsLoaded) {
        try {
          final libs = await _client.photoLibraryList();
          _libraries = libs.items;
          // 只有拿到才记「已加载」：一次超时不至于让筛选条整页缺失
          _libsLoaded = true;
          // 之前选中过的目录可能已经不在了（共享被撤销）：退回「全部目录」
          if (_libraryId != null && !_libraries.any((l) => l.id == _libraryId)) {
            _libraryId = null;
          }
        } catch (_) {
          _libraries = const [];
        }
      }
      final res = await _client.photoJourneyTrips(
        from: _from,
        to: _to,
        libraryId: _libraryId,
        minStops: _minStops,
        crossCity: _crossCityOnly ? true : null,
        includeHidden: _showHidden ? true : null,
        sort: _sort,
        limit: 30,
      );
      // state 只用来解释「为什么列表可能是现算的」，拿不到不影响主流程
      PhotoJourneyState? state;
      try {
        state = await _client.photoJourneyState();
      } catch (_) {
        state = null;
      }
      if (!mounted) return;
      setState(() {
        _data = res;
        _state = state;
        _hiddenByHome = res.hiddenByHome;
        _items
          ..clear()
          ..addAll(res.items);
        _loading = false;
      });
      // 选中的 id 已经不在列表里（被隐藏 / 合并 / 打散）：从选择态里剔掉
      final ids = res.items.map((t) => t.id).toSet();
      for (final id in _selected.where((id) => !ids.contains(id)).toList()) {
        _selection.setSelected(id, false);
      }
      _scheduleBulkSync();
    } catch (e) {
      if (!mounted) return;
      setState(() {
        _error = '$e';
        _loading = false;
      });
    }
  }

  Future<void> _loadMore() async {
    final cursor = _data?.nextCursor;
    if (cursor == null || cursor.isEmpty || _loadingMore) return;
    setState(() => _loadingMore = true);
    try {
      final res = await _client.photoJourneyTrips(
        from: _from,
        to: _to,
        libraryId: _libraryId,
        minStops: _minStops,
        crossCity: _crossCityOnly ? true : null,
        includeHidden: _showHidden ? true : null,
        sort: _sort,
        cursor: cursor,
        limit: 30,
      );
      if (!mounted) return;
      setState(() {
        _data = res;
        _items.addAll(res.items);
        _loadingMore = false;
      });
    } catch (_) {
      if (!mounted) return;
      setState(() => _loadingMore = false);
    }
  }

  Future<void> _open(PhotoJourneyTripSummary trip) async {
    await Navigator.of(context).push<bool>(
      MaterialPageRoute<bool>(
        builder: (_) => JourneyDetailPage(tripId: trip.id, trip: trip),
      ),
    );
    // 回放页里可能改名 / 隐藏 / 拆开，回来一律重新拉一次，否则看到的是旧骨架
    if (mounted) await _load();
  }

  /* ---------------- 用户纠正：改名 / 隐藏 / 合并 ---------------- */

  Future<void> _rename(PhotoJourneyTripSummary trip) async {
    final name = await _askText(
      title: tr('photo.journey.rename.title'),
      hint: tr('photo.journey.rename.hint'),
      initial: trip.title,
    );
    if (name == null || name.trim().isEmpty || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      await _client.photoJourneyRename(id: trip.id, body: PhotoJourneyRenameBody(title: name.trim()));
      if (!mounted) return;
      if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.rename.done'), icon: true);
      await _load();
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
    }
  }

  Future<void> _toggleHide(PhotoJourneyTripSummary trip) async {
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      await _client.photoJourneyHide(
        id: trip.id,
        body: PhotoJourneyHideBody(hidden: !trip.hidden),
      );
      if (!mounted) return;
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          trip.hidden ? tr('photo.journey.action.unhide') : tr('photo.journey.hidden.badge'),
          icon: true,
        );
      }
      await _load();
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
    }
  }

  void _enterSelect(PhotoJourneyTripSummary trip) {
    _selection.enter(initialId: trip.id);
  }

  void _exitSelect() {
    _selection.exit();
  }

  Future<void> _dissolveSelected() async {
    if (_busy || _selected.length != 1) return;
    final id = _selected.first;
    PhotoJourneyTripSummary? trip;
    for (final t in _items) {
      if (t.id == id) {
        trip = t;
        break;
      }
    }
    if (trip == null) return;
    final ok = await NasConfirmDialog.show(
      context,
      title: tr('photo.journey.dissolve.confirmTitle'),
      message: '${trip.title}\n\n${tr('photo.journey.dissolve.confirmBody')}',
      confirmText: tr('photo.journey.dissolve.confirm'),
      cancelText: tr('photo.journey.action.cancel'),
    );
    if (ok != true || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _busy = true);
    try {
      final res = await _client.photoJourneyDissolve(id: trip.id);
      if (!mounted) return;
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          res.mode == 'split'
              ? tr('photo.journey.dissolve.splitDone')
              : tr('photo.journey.dissolve.done', {'count': '${res.trips.length}'}),
          icon: true,
        );
      }
      _exitSelect();
      await _load();
    } on ApiError catch (e) {
      if (messenger != null) {
        final msg = e.code == 'dissolve-split' || e.code == 'split-at-edge' || e.code == 'split-no-anchor'
            ? tr('photo.journey.dissolve.splitLocked')
            : tr('photo.journey.dissolve.failed');
        NasSnack.showOn(messenger, msg, error: true);
      }
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /* ---------------- 家：设置城市 / 更换 / 屏蔽 ---------------- */

  Future<List<PhotoJourneyRegion>> _ensureRegions() async {
    if (_regions != null) return _regions!;
    final res = await _client.photoJourneyRegions();
    _regions = res.items;
    return res.items;
  }

  Future<JourneyRegionPick?> _pickRegion({String? province, String? city}) async {
    final messenger = ScaffoldMessenger.maybeOf(context);
    List<PhotoJourneyRegion> regions;
    try {
      regions = await _ensureRegions();
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.load', {'error': '$e'}), error: true);
      }
      return null;
    }
    if (!mounted) return null;
    if (regions.isEmpty) {
      if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.home.empty'));
      return null;
    }
    return showJourneyRegionPickerDialog(
      context,
      regions: regions,
      initialProvince: province,
      initialCity: city,
    );
  }

  Future<bool> _saveHome(String province, String city, {required bool block, bool changed = false}) async {
    final messenger = ScaffoldMessenger.maybeOf(context);
    try {
      final saved = await _client.photoJourneySetHome(
        body: PhotoJourneyHomeBody(province: province, city: city, block: block),
      );
      if (!mounted) return false;
      setState(() => _home = saved);
      if (messenger != null) {
        NasSnack.showOn(
          messenger,
          changed
              ? tr('photo.journey.home.changed', {'city': saved.city})
              : tr('photo.journey.home.saved', {'city': saved.city}),
          icon: true,
        );
      }
      await _load();
      return true;
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
      return false;
    }
  }

  /// 未设置家：点「开启识别」→ 选省市 → 小窗显示「正在识别旅程」（可关闭）→ 保存并按新家重算 → 刷新列表
  Future<void> _setupHome() async {
    final pick = await _pickRegion();
    if (pick == null || !mounted) return;
    final messenger = ScaffoldMessenger.maybeOf(context);
    await showJourneyRecognizingDialog(
      context,
      run: () async {
        try {
          final saved = await _client.photoJourneySetHome(
            body: PhotoJourneyHomeBody(province: pick.province, city: pick.city, block: true),
          );
          if (!mounted) return;
          setState(() => _home = saved);
          await _load();
          if (mounted && messenger != null) {
            NasSnack.showOn(
              messenger,
              tr('photo.journey.home.saved', {'city': saved.city}),
              icon: true,
            );
          }
        } catch (e) {
          if (mounted && messenger != null) {
            NasSnack.showOn(
              messenger,
              tr('photo.journey.error.write', {'error': '$e'}),
              error: true,
            );
          }
          rethrow;
        }
      },
    );
  }

  /// 重新识别：清指纹后重建全部旅程（保留改名/合并/打散），随后刷新列表
  Future<bool> _rebuildJourneys() async {
    if (_busy) return false;
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _busy = true);
    try {
      final st = await _client.photoJourneyRebuild();
      if (!mounted) return false;
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.rebuild.done', {'count': '${st.tripCount}'}), icon: true);
      }
      await _load();
      return !st.lastError.isNotEmpty;
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
      return false;
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  Future<void> _openHomeDialog() async {
    final home = _home;
    if (home == null || !home.configured) {
      await _setupHome();
      return;
    }
    await showDialog<void>(
      context: context,
      builder: (ctx) => JourneyHomeDialog(
        home: home,
        onSave: (province, city, block) => _saveHome(province, city, block: block),
        onChangeCity: (province, city, block) async {
          final pick = await _pickRegion(province: province, city: city);
          if (pick == null) return null;
          final ok = await _saveHome(pick.province, pick.city, block: block, changed: true);
          return ok ? pick : null;
        },
        onRebuild: _rebuildJourneys,
      ),
    );
    if (mounted) await _load();
  }

  /// 手机端外壳底部多选工具条（桌面端取不到 NasBulkScope，返回后什么也不做）
  void _scheduleBulkSync() {
    if (_bulkSyncScheduled) return;
    _bulkSyncScheduled = true;
    WidgetsBinding.instance.addPostFrameCallback((_) {
      _bulkSyncScheduled = false;
      if (!mounted) return;
      final ctl = NasBulkScope.maybeOf(context);
      if (ctl == null) return;
      if (!_selecting) {
        ctl.hide();
        return;
      }
      final count = _selected.length;
      ctl.show(
        NasBulkSpec(
          title: tr('photo.journey.merge.selected', {'count': '$count'}),
          onClose: _exitSelect,
          actions: [
            NasBulkAction(
              icon: Icons.merge_type,
              tooltip: tr('photo.journey.action.merge'),
              enabled: count >= 2 && !_busy,
              onPressed: _mergeSelected,
            ),
            NasBulkAction(
              icon: Icons.call_split,
              tooltip: count == 1 ? tr('photo.journey.action.dissolve') : tr('photo.journey.dissolve.needOne'),
              enabled: count == 1 && !_busy,
              onPressed: _dissolveSelected,
            ),
          ],
        ),
      );
    });
  }

  Future<void> _mergeSelected() async {
    if (_busy) return;
    final picked = _items.where((t) => _selected.contains(t.id)).toList()
      ..sort((a, b) => a.startAt - b.startAt);
    if (picked.length < 2) return;
    final title = await _askText(
      title: tr('photo.journey.merge.title'),
      hint: tr('photo.journey.merge.hint'),
      initial: '',
    );
    if (title == null || !mounted) return;
    final ids = picked.map((t) => t.id).toList();
    final messenger = ScaffoldMessenger.maybeOf(context);
    setState(() => _busy = true);
    try {
      await _client.photoJourneyMerge(
        body: PhotoJourneyMergeBody(
          tripIds: ids,
          title: title.trim().isEmpty ? null : title.trim(),
        ),
      );
      if (!mounted) return;
      if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.merge.done'), icon: true);
      _exitSelect();
      await _load();
    } on ApiError catch (e) {
      // 间隔太远的「硬拆两趟」：服务端拒绝，用户确认后带 force 再试一次
      if (e.code == 'merge-not-adjacent' && mounted) {
        setState(() => _busy = false);
        final ok = await NasConfirmDialog.show(
          context,
          title: tr('photo.journey.merge.title'),
          message: tr('photo.journey.merge.far'),
          confirmText: tr('photo.journey.merge.force'),
          cancelText: tr('photo.journey.action.cancel'),
        );
        if (!ok || !mounted) return;
        setState(() => _busy = true);
        try {
          await _client.photoJourneyMerge(
            body: PhotoJourneyMergeBody(
              tripIds: ids,
              title: title.trim().isEmpty ? null : title.trim(),
              force: true,
            ),
          );
          if (!mounted) return;
          if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.merge.done'), icon: true);
          _exitSelect();
          await _load();
          return;
        } catch (err) {
          if (messenger != null) {
            NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$err'}), error: true);
          }
        }
      } else if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': e.message}), error: true);
      }
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
    } finally {
      if (mounted) setState(() => _busy = false);
    }
  }

  /// 拆开：列表里没有段的时间轴，默认拿「最长一段移动的中点」当刀口
  /// （回放页里可以拖到想拆的那一刻再拆，精细操作在那边）。
  Future<void> _split(PhotoJourneyTripSummary trip) async {
    final messenger = ScaffoldMessenger.maybeOf(context);
    late int at;
    try {
      final detail = await _client.photoJourneyTrip(id: trip.id);
      at = _splitPointOf(detail);
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
      return;
    }
    if (!mounted) return;
    final ok = await NasConfirmDialog.show(
      context,
      title: tr('photo.journey.split.title'),
      message: '${tr('photo.journey.split.hint')}\n\n${_dateTime(at)}',
      confirmText: tr('photo.journey.action.split'),
      cancelText: tr('photo.journey.action.cancel'),
    );
    if (!ok || !mounted) return;
    try {
      await _client.photoJourneySplit(id: trip.id, body: PhotoJourneySplitBody(at: at));
      if (!mounted) return;
      if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.split.done'), icon: true);
      await _load();
    } on ApiError {
      if (messenger != null) NasSnack.showOn(messenger, tr('photo.journey.split.failed'), error: true);
    } catch (e) {
      if (messenger != null) {
        NasSnack.showOn(messenger, tr('photo.journey.error.write', {'error': '$e'}), error: true);
      }
    }
  }

  int _splitPointOf(PhotoJourneyTripDetail detail) {
    PhotoJourneyLeg? longest;
    for (final leg in detail.legs) {
      if (longest == null || leg.arriveAt - leg.departAt > longest.arriveAt - longest.departAt) {
        longest = leg;
      }
    }
    if (longest != null && longest.arriveAt > longest.departAt) {
      return (longest.departAt + longest.arriveAt) ~/ 2;
    }
    return (detail.trip.startAt + detail.trip.endAt) ~/ 2;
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

  @override
  Widget build(BuildContext context) {
    _scheduleBulkSync();
    if (_loading) return const NasLoading();
    if (_error != null) {
      return NasErrorState(
        message: tr('photo.journey.error.load', {'error': _error!}),
        onRetry: _load,
        retryText: tr('photo.journey.retry'),
      );
    }
    final data = _data;
    final compact = isCompactWidth(context);
    final empty = data == null || _items.isEmpty;
    final content = ListView(
      padding: EdgeInsets.fromLTRB(
        NasTokens.spaceLg,
        NasTokens.spaceLg,
        NasTokens.spaceLg,
        _selecting ? 120 : NasTokens.spaceLg,
      ),
      children: [
        _header(data),
        if (_state != null && _state!.lastError.isNotEmpty) ...[
          const SizedBox(height: NasTokens.spaceMd),
          _rebuildBanner(),
        ],
        if (empty) ...[
          const SizedBox(height: NasTokens.spaceLg),
          SizedBox(
            height: 320,
            child: NasEmptyState(
              title: tr('photo.journey.empty'),
              message: tr('photo.journey.emptyHint'),
              icon: Icons.travel_explore_outlined,
              action: FilledButton.tonal(
                onPressed: _load,
                child: Text(tr('photo.journey.retry')),
              ),
            ),
          ),
        ] else ...[
          const SizedBox(height: NasTokens.spaceMd),
          _filters(),
          if ((_state?.droppedTrips ?? 0) > 0 && !_dropNoticeDismissed) ...[
            const SizedBox(height: NasTokens.spaceSm),
            _dropNotice(_state!.droppedTrips),
          ],
          if ((_home?.configured ?? false) && (_home?.block ?? false) && _hiddenByHome > 0) ...[
            const SizedBox(height: NasTokens.spaceSm),
            _homeBlockedNotice(_hiddenByHome),
          ],
          const SizedBox(height: NasTokens.spaceMd),
          LayoutBuilder(
            builder: (context, box) {
              final cols = box.maxWidth >= 1180
                  ? 3
                  : box.maxWidth >= 760
                      ? 2
                      : 1;
              final gap = NasTokens.spaceMd;
              final width = (box.maxWidth - gap * (cols - 1)) / cols;
              return Wrap(
                spacing: gap,
                runSpacing: gap,
                children: [
                  for (final trip in _items)
                    SizedBox(width: width, child: _tripCard(trip)),
                ],
              );
            },
          ),
          if (data.folded > 0 && _minStops > 1) ...[
            const SizedBox(height: NasTokens.spaceMd),
            Center(
              child: TextButton.icon(
                onPressed: () {
                  _minStops = 1;
                  _load();
                },
                icon: const Icon(Icons.unfold_more, size: 18),
                label: Text(tr('photo.journey.folded', {'count': '${data.folded}'})),
              ),
            ),
          ],
          if (data.nextCursor != null && data.nextCursor!.isNotEmpty) ...[
            const SizedBox(height: NasTokens.spaceMd),
            Center(
              child: _loadingMore
                  ? const Padding(
                      padding: EdgeInsets.all(8),
                      child: SizedBox(width: 20, height: 20, child: CircularProgressIndicator(strokeWidth: 2)),
                    )
                  : OutlinedButton(
                      onPressed: _loadMore,
                      child: Text(tr('photo.journey.loadMore')),
                    ),
            ),
          ],
        ],
        const SizedBox(height: NasTokens.spaceLg),
      ],
    );
    return NasSelectionOverlay(
      bar: _selecting && !compact ? _selectBar() : null,
      child: content,
    );
  }

  Widget _header(PhotoJourneyTripList? data) {
    final style = context.nasStyle;
    final total = data?.total ?? _items.length;
    return Container(
      padding: const EdgeInsets.all(16),
      decoration: BoxDecoration(
        color: style.panelColor,
        borderRadius: BorderRadius.circular(14),
        border: Border.all(color: style.panelBorderColor),
      ),
      child: Row(
        crossAxisAlignment: CrossAxisAlignment.start,
        children: [
          Expanded(
            child: Column(
              crossAxisAlignment: CrossAxisAlignment.start,
              children: [
                Text(
                  tr('photo.journey.title'),
                  style: const TextStyle(fontSize: 16, fontWeight: FontWeight.w600),
                ),
                const SizedBox(height: 4),
                Text(
                  '${tr('photo.journey.hint')} · ${tr('photo.journey.totalCount', {'count': '$total'})}',
                  style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
                ),
              ],
            ),
          ),
          const SizedBox(width: 12),
          IconButton(
            tooltip: tr('photo.journey.rebuild.action'),
            onPressed: _busy ? null : _rebuildJourneys,
            visualDensity: VisualDensity.compact,
            iconSize: 18,
            icon: _busy
                ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
                : const Icon(Icons.refresh),
          ),
          const SizedBox(width: 4),
          _homeEntry(),
        ],
      ),
    );
  }

  /// 顶部右侧：未设置家 = 「开启识别」按钮；已设置 = 家 · 城市，点开设置弹窗
  Widget _homeEntry() {
    final home = _home;
    if (home == null || !home.configured) {
      return FilledButton.tonalIcon(
        onPressed: _setupHome,
        icon: const Icon(Icons.my_location, size: 16),
        label: Text(tr('photo.journey.home.enable')),
      );
    }
    final scheme = Theme.of(context).colorScheme;
    return Material(
      color: context.nasStyle.chipColor,
      borderRadius: BorderRadius.circular(12),
      child: InkWell(
        borderRadius: BorderRadius.circular(12),
        onTap: _openHomeDialog,
        child: Padding(
          padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 6),
          child: Row(
            mainAxisSize: MainAxisSize.min,
            children: [
              Icon(Icons.home_outlined, size: 18, color: scheme.primary),
              const SizedBox(width: 6),
              Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                mainAxisSize: MainAxisSize.min,
                children: [
                  Text(
                    home.city,
                    style: const TextStyle(fontSize: 14, fontWeight: FontWeight.w600, height: 1.15),
                  ),
                  Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      Text(
                        tr('photo.journey.home.badge'),
                        style: TextStyle(fontSize: 10, color: context.nasTextSecondary, height: 1.2),
                      ),
                      if (home.block) ...[
                        const SizedBox(width: 3),
                        Icon(Icons.visibility_off_outlined, size: 10, color: context.nasTextSecondary),
                      ],
                    ],
                  ),
                ],
              ),
              const SizedBox(width: 2),
              Icon(Icons.arrow_drop_down, size: 18, color: context.nasTextSecondary),
            ],
          ),
        ),
      ),
    );
  }

  Widget _homeBlockedNotice(int count) {
    return Row(
      children: [
        Icon(Icons.home_outlined, size: 14, color: context.nasTextSecondary),
        const SizedBox(width: 6),
        Expanded(
          child: Text(
            tr('photo.journey.home.blockedCount', {'count': '$count'}),
            style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
          ),
        ),
      ],
    );
  }

  /// 重算失败的窄提示：告诉用户「看到的是现算结果」，不是数据丢了
  Widget _rebuildBanner() {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
      decoration: BoxDecoration(
        color: Theme.of(context).colorScheme.errorContainer.withValues(alpha: 0.35),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: Theme.of(context).colorScheme.error.withValues(alpha: 0.35)),
      ),
      child: Row(
        children: [
          Icon(Icons.sync_problem, size: 15, color: Theme.of(context).colorScheme.error),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              tr('photo.journey.rebuild.failed'),
              style: const TextStyle(fontSize: 11),
            ),
          ),
        ],
      ),
    );
  }

  /// 共享被撤销 / 来源目录被删：那一批旅程会从结果里消失。
  /// 说破一句，比让用户以为「照片丢了」好。
  Widget _dropNotice(int count) {
    final scheme = Theme.of(context).colorScheme;
    return Container(
      padding: const EdgeInsets.fromLTRB(12, 6, 6, 6),
      decoration: BoxDecoration(
        color: scheme.secondaryContainer.withValues(alpha: 0.35),
        borderRadius: BorderRadius.circular(10),
        border: Border.all(color: scheme.outlineVariant),
      ),
      child: Row(
        children: [
          Icon(Icons.folder_off_outlined, size: 15, color: context.nasTextSecondary),
          const SizedBox(width: 8),
          Expanded(
            child: Text(
              tr('photo.journey.libraries.dropNotice', {'count': '$count'}),
              style: const TextStyle(fontSize: 11),
            ),
          ),
          IconButton(
            tooltip: tr('photo.journey.action.cancel'),
            icon: const Icon(Icons.close, size: 14),
            visualDensity: VisualDensity.compact,
            onPressed: () => setState(() => _dropNoticeDismissed = true),
          ),
        ],
      ),
    );
  }

  /// 桌面 / 宽屏：右下角公共多选浮层条（手机窄屏由外壳底部多选工具条接管）
  Widget _selectBar() {
    final ids = _items.map((t) => t.id);
    final count = _selected.length;
    return NasSelectionFloatingBar(
      title: tr('photo.journey.merge.selected', {'count': '$count'}),
      allSelected: _selection.allSelected(ids),
      onToggleAll: () => _selection.toggleAll(ids),
      onClose: _exitSelect,
      actions: [
        NasSelectionAction(
          label: tr('photo.journey.action.merge'),
          icon: Icons.merge_type,
          enabled: count >= 2 && !_busy,
          onPressed: _mergeSelected,
        ),
        NasSelectionAction(
          label: tr('photo.journey.action.dissolve'),
          icon: Icons.call_split,
          enabled: count == 1 && !_busy,
          onPressed: _dissolveSelected,
        ),
      ],
    );
  }

  Widget _filters() {
    return Column(
      crossAxisAlignment: CrossAxisAlignment.start,
      children: [
        _filterRow(),
        _libraryFilter(),
      ],
    );
  }

  /// 来源目录筛选：只有「一个以上目录」才值得占位。
  /// 超过 5 个收进下拉 —— 卡片网格上面不想出现两行 chip。
  Widget _libraryFilter() {
    if (_libraries.length < 2) return const SizedBox.shrink();
    final value = _libraryId;
    if (_libraries.length > 5) {
      final matches = _libraries.where((l) => l.id == value);
      final current = matches.isEmpty ? null : matches.first;
      return Padding(
        padding: const EdgeInsets.only(top: 8),
        child: PopupMenuButton<String>(
          tooltip: tr('photo.journey.filter.allLibraries'),
          onSelected: (v) {
            _libraryId = v == '*' ? null : v;
            _load();
          },
          itemBuilder: (context) => [
            PopupMenuItem(value: '*', child: Text(tr('photo.journey.filter.allLibraries'))),
            for (final lib in _libraries)
              PopupMenuItem(value: lib.id, child: Text(_libraryLabel(lib))),
          ],
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: context.nasStyle.chipColor,
              borderRadius: BorderRadius.circular(20),
              border: Border.all(color: context.nasStyle.panelBorderColor),
            ),
            child: Row(
              mainAxisSize: MainAxisSize.min,
              children: [
                const Icon(Icons.photo_library_outlined, size: 15),
                const SizedBox(width: 4),
                Text(
                  current == null ? tr('photo.journey.filter.allLibraries') : _libraryLabel(current),
                  style: const TextStyle(fontSize: 12),
                ),
                const Icon(Icons.arrow_drop_down, size: 18),
              ],
            ),
          ),
        ),
      );
    }
    return Padding(
      padding: const EdgeInsets.only(top: 8),
      child: Wrap(
        spacing: 8,
        runSpacing: 4,
        children: [
          ChoiceChip(
            label: Text(tr('photo.journey.filter.allLibraries'), style: const TextStyle(fontSize: 12)),
            selected: value == null,
            visualDensity: VisualDensity.compact,
            onSelected: (_) {
              if (value == null) return;
              _libraryId = null;
              _load();
            },
          ),
          for (final lib in _libraries)
            ChoiceChip(
              avatar: lib.shared ? const Icon(Icons.people_outline, size: 14) : null,
              label: Text(_libraryLabel(lib), style: const TextStyle(fontSize: 12)),
              selected: value == lib.id,
              visualDensity: VisualDensity.compact,
              onSelected: (_) {
                if (value == lib.id) return;
                _libraryId = lib.id;
                _load();
              },
            ),
        ],
      ),
    );
  }

  String _libraryLabel(PhotoLibraryItem lib) =>
      lib.shared ? '${lib.name} · ${tr('photo.journey.libraries.shared')}' : lib.name;

  Widget _filterRow() {
    return Row(
      children: [
        FilterChip(
          label: Text(tr('photo.journey.filter.crossCity'), style: const TextStyle(fontSize: 12)),
          selected: _crossCityOnly,
          visualDensity: VisualDensity.compact,
          onSelected: (v) {
            _crossCityOnly = v;
            _load();
          },
        ),
        const SizedBox(width: 8),
        FilterChip(
          label: Text(
            _showHidden ? tr('photo.journey.hidden.off') : tr('photo.journey.hidden.on'),
            style: const TextStyle(fontSize: 12),
          ),
          selected: _showHidden,
          visualDensity: VisualDensity.compact,
          onSelected: (v) {
            _showHidden = v;
            _load();
          },
        ),
        const SizedBox(width: 8),
        PopupMenuButton<String>(
          tooltip: tr('photo.journey.sortLabel'),
          initialValue: _sort,
          onSelected: (v) {
            if (v == _sort) return;
            _sort = v;
            _load();
          },
          itemBuilder: (context) => [
            PopupMenuItem(value: 'time', child: Text(tr('photo.journey.sort.time'))),
            PopupMenuItem(value: 'km', child: Text(tr('photo.journey.sort.km'))),
            PopupMenuItem(value: 'photos', child: Text(tr('photo.journey.sort.photos'))),
          ],
          child: Container(
            padding: const EdgeInsets.symmetric(horizontal: 12, vertical: 8),
            decoration: BoxDecoration(
              color: context.nasStyle.chipColor,
              borderRadius: BorderRadius.circular(20),
              border: Border.all(color: context.nasStyle.panelBorderColor),
            ),
            child: Row(
              children: [
                const Icon(Icons.swap_vert, size: 15),
                const SizedBox(width: 4),
                Text(_sortLabel(), style: const TextStyle(fontSize: 12)),
              ],
            ),
          ),
        ),
        const SizedBox(width: 8),
        const Spacer(),
        Flexible(
          child: Text(
            _selecting ? tr('photo.journey.select.hint') : tr('photo.journey.tapHint'),
            maxLines: 1,
            overflow: TextOverflow.ellipsis,
            style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
          ),
        ),
        const SizedBox(width: 4),
        NasSelectionToggleButton(
          active: _selecting,
          onPressed: () {
            if (_selecting) {
              _exitSelect();
            } else {
              _selection.enter();
            }
          },
          enterTooltip: tr('photo.journey.action.select'),
        ),
      ],
    );
  }

  Widget _tripCard(PhotoJourneyTripSummary trip) {
    final style = context.nasStyle;
    final cover = trip.coverPath.isEmpty ? null : _media.thumbnail(trip.coverPath, size: 640);
    final selected = _selected.contains(trip.id);
    // Material 不允许 shape 与 borderRadius 同时传：选中描边与圆角统一走 shape
    Widget card = Material(
      color: style.panelColor,
      clipBehavior: Clip.antiAlias,
      shape: RoundedRectangleBorder(
        borderRadius: BorderRadius.circular(14),
        side: selected
            ? BorderSide(color: Theme.of(context).colorScheme.primary, width: 2)
            : BorderSide.none,
      ),
      child: InkWell(
        onTap: () {
          if (_selecting) {
            _selection.toggle(trip.id);
          } else {
            _open(trip);
          }
        },
        child: Column(
          crossAxisAlignment: CrossAxisAlignment.stretch,
          children: [
            Stack(
              children: [
                AspectRatio(
                  aspectRatio: 16 / 9,
                  // 选择态圆勾只叠在有确定高度的封面上：整张卡片高度未定，
                  // 若把 NasSelectionCover（StackFit.expand）套在整个卡外面会触发布局报错
                  child: _selecting
                      ? NasSelectionCover(
                          selected: selected,
                          chipSize: 22,
                          inset: 8,
                          child: NasCoverImage(
                            url: cover,
                            headers: ApiSession.instance.authHeaders,
                            cacheWidth: 640,
                            borderRadius: 0,
                            icon: Icons.landscape_outlined,
                          ),
                        )
                      : NasCoverImage(
                          url: cover,
                          headers: ApiSession.instance.authHeaders,
                          cacheWidth: 640,
                          borderRadius: 0,
                          icon: Icons.landscape_outlined,
                        ),
                ),
                Positioned(
                  left: _selecting ? 36 : 10,
                  top: 10,
                  child: _pill(
                    journeyModeLabel(trip.mode),
                    icon: _modeIcon(trip.mode),
                  ),
                ),
                Positioned(
                  right: 10,
                  top: 10,
                  child: _pill(
                    trip.days <= 1
                        ? tr('photo.journey.oneDay')
                        : tr('photo.journey.daysNights', {'days': '${trip.days}', 'nights': '${trip.nights}'}),
                  ),
                ),
                if (trip.hidden)
                  Positioned(
                    right: 10,
                    bottom: 10,
                    child: _pill(tr('photo.journey.hidden.badge'), icon: Icons.visibility_off_outlined),
                  ),
                // 这一趟的照片来自多个目录（跨库合并）：说清来源，免得用户以为「混进了别人的照片」
                if (trip.libraryIds.length > 1)
                  Positioned(
                    left: 10,
                    bottom: 10,
                    child: _pill(
                      tr('photo.journey.libraries.badge', {'count': '${trip.libraryIds.length}'}),
                      icon: Icons.folder_copy_outlined,
                    ),
                  ),
                if (!_selecting)
                  Positioned(
                    right: 6,
                    bottom: 4,
                    child: _menu(trip),
                  ),
              ],
            ),
              Padding(
                padding: const EdgeInsets.fromLTRB(12, 10, 12, 12),
                child: Column(
                  crossAxisAlignment: CrossAxisAlignment.start,
                  children: [
                    Text(
                      trip.title,
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: const TextStyle(fontSize: 15, fontWeight: FontWeight.w600),
                    ),
                    const SizedBox(height: 4),
                    Text(
                      '${_date(trip.startAt)} · ${trip.km.toStringAsFixed(0)} km · '
                      '${tr('photo.journey.photos', {'count': '${trip.photoCount}'})} · '
                      '${tr('photo.journey.stops', {'count': '${trip.stopCount}'})}',
                      maxLines: 1,
                      overflow: TextOverflow.ellipsis,
                      style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
                    ),
                    const SizedBox(height: 8),
                    Row(
                      children: [
                        if (trip.placeChain.isNotEmpty)
                          Expanded(
                            child: Text(
                              trip.placeChain.join(' · '),
                              maxLines: 1,
                              overflow: TextOverflow.ellipsis,
                              style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
                            ),
                          )
                        else
                          const Spacer(),
                        const SizedBox(width: 8),
                        Icon(Icons.play_circle_outline, size: 18, color: Theme.of(context).colorScheme.primary),
                        const SizedBox(width: 4),
                        Text(
                          tr('photo.journey.replay'),
                          style: TextStyle(fontSize: 12, color: Theme.of(context).colorScheme.primary),
                        ),
                      ],
                    ),
                    if (trip.inferredCount > 0) ...[
                      const SizedBox(height: 6),
                      Row(
                        children: [
                          Icon(Icons.place_outlined, size: 12, color: context.nasTextSecondary),
                          const SizedBox(width: 3),
                          Text(
                            tr('photo.journey.inferredCount', {'count': '${trip.inferredCount}'}),
                            style: TextStyle(fontSize: 10, color: context.nasTextSecondary),
                          ),
                        ],
                      ),
                    ],
                  ],
                ),
              ),
            ],
          ),
        ),
      );
    if (_selecting) return card;
    // 桌面 / Web：右键菜单里「多选」；手机：长按直接进多选
    Widget wrapped = NasContextMenuRegion(entries: _cardMenuEntries(trip), child: card);
    if (isCompactWidth(context)) {
      wrapped = GestureDetector(onLongPress: () => _enterSelect(trip), child: wrapped);
    }
    return wrapped;
  }

  List<NasMenuEntry> _cardMenuEntries(PhotoJourneyTripSummary trip) {
    return [
      NasMenuEntry(
        label: tr('photo.journey.action.select'),
        icon: Icons.checklist,
        onSelected: () => _enterSelect(trip),
      ),
      const NasMenuEntry.divider(),
      NasMenuEntry(
        label: tr('photo.journey.action.rename'),
        icon: Icons.drive_file_rename_outline,
        onSelected: () => _rename(trip),
      ),
      NasMenuEntry(
        label: trip.hidden ? tr('photo.journey.action.unhide') : tr('photo.journey.action.hide'),
        icon: trip.hidden ? Icons.visibility_outlined : Icons.visibility_off_outlined,
        onSelected: () => _toggleHide(trip),
      ),
      NasMenuEntry(
        label: tr('photo.journey.action.split'),
        icon: Icons.content_cut,
        onSelected: () => _split(trip),
      ),
    ];
  }

  /// 卡片菜单：改名 / 隐藏（拆开放在回放页，那里才选得了「从哪一刻拆」）
  Widget _menu(PhotoJourneyTripSummary trip) {
    return Material(
      color: Colors.black38,
      shape: const CircleBorder(),
      clipBehavior: Clip.antiAlias,
      child: PopupMenuButton<String>(
        tooltip: tr('photo.journey.action.more'),
        icon: const Icon(Icons.more_horiz, size: 18, color: Colors.white),
        padding: EdgeInsets.zero,
        onSelected: (v) {
          switch (v) {
            case 'rename':
              _rename(trip);
              break;
            case 'hide':
            case 'unhide':
              _toggleHide(trip);
              break;
            case 'split':
              _split(trip);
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
            value: trip.hidden ? 'unhide' : 'hide',
            child: ListTile(
              dense: true,
              contentPadding: EdgeInsets.zero,
              leading: Icon(
                trip.hidden ? Icons.visibility_outlined : Icons.visibility_off_outlined,
                size: 18,
              ),
              title: Text(
                trip.hidden ? tr('photo.journey.action.unhide') : tr('photo.journey.action.hide'),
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
            ),
          ),
        ],
      ),
    );
  }

  Widget _pill(String text, {IconData? icon}) {
    return Container(
      padding: const EdgeInsets.symmetric(horizontal: 8, vertical: 3),
      decoration: BoxDecoration(
        color: Colors.black54,
        borderRadius: BorderRadius.circular(20),
      ),
      child: Row(
        mainAxisSize: MainAxisSize.min,
        children: [
          if (icon != null) ...[
            Icon(icon, size: 12, color: Colors.white),
            const SizedBox(width: 3),
          ],
          Text(text, style: const TextStyle(fontSize: 10, color: Colors.white)),
        ],
      ),
    );
  }

  /// 排序标签显式列举：`tr('photo.journey.sort.$x')` 这种拼接会被 i18n 抽取器
  /// 当成「注册了一个 photo.journey.sort 空键」，中文表就会多一条空值。
  String _sortLabel() {
    switch (_sort) {
      case 'km':
        return tr('photo.journey.sort.km');
      case 'photos':
        return tr('photo.journey.sort.photos');
      default:
        return tr('photo.journey.sort.time');
    }
  }

  IconData _modeIcon(String mode) {
    switch (mode) {
      case 'car':
        return Icons.directions_car_outlined;
      case 'train':
        return Icons.train_outlined;
      case 'flight':
        return Icons.flight_outlined;
      case 'bike':
        return Icons.directions_bike;
      case 'walk':
        return Icons.directions_walk;
      default:
        return Icons.travel_explore_outlined;
    }
  }

  String _date(int sec) {
    if (sec <= 0) return '-';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String p(int n) => n.toString().padLeft(2, '0');
    return '${d.year}-${p(d.month)}-${p(d.day)}';
  }

  String _dateTime(int sec) {
    if (sec <= 0) return '-';
    final d = DateTime.fromMillisecondsSinceEpoch(sec * 1000);
    String p(int n) => n.toString().padLeft(2, '0');
    return '${_date(sec)} ${p(d.hour)}:${p(d.minute)}';
  }
}
