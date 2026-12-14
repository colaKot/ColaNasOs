import 'package:flutter/material.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_media/nas_media.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'journey_detail_page.dart';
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

  /// 多选合并：长按进入，点选相邻几趟再并
  bool _selecting = false;
  final Set<String> _selected = <String>{};
  bool _busy = false;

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
    _load();
  }

  Future<void> _load() async {
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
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
        _items
          ..clear()
          ..addAll(res.items);
        _selected.removeWhere((id) => !res.items.any((t) => t.id == id));
        _loading = false;
      });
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

  void _toggleSelect(PhotoJourneyTripSummary trip) {
    setState(() {
      _selecting = true;
      if (_selected.contains(trip.id)) {
        _selected.remove(trip.id);
        if (_selected.isEmpty) _selecting = false;
      } else {
        _selected.add(trip.id);
      }
    });
  }

  void _exitSelect() {
    setState(() {
      _selecting = false;
      _selected.clear();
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
    if (_loading) return const NasLoading();
    if (_error != null) {
      return NasErrorState(
        message: tr('photo.journey.error.load', {'error': _error!}),
        onRetry: _load,
        retryText: tr('photo.journey.retry'),
      );
    }
    final data = _data;
    if (data == null || _items.isEmpty) {
      return NasEmptyState(
        title: tr('photo.journey.empty'),
        message: tr('photo.journey.emptyHint'),
        icon: Icons.travel_explore_outlined,
        action: FilledButton.tonal(
          onPressed: _load,
          child: Text(tr('photo.journey.retry')),
        ),
      );
    }
    return ListView(
      padding: const EdgeInsets.all(NasTokens.spaceLg),
      children: [
        _header(data),
        if (_state != null && _state!.lastError.isNotEmpty) ...[
          const SizedBox(height: NasTokens.spaceMd),
          _rebuildBanner(),
        ],
        const SizedBox(height: NasTokens.spaceMd),
        _selecting ? _selectBar() : _filters(),
        if (!_selecting && (_state?.droppedTrips ?? 0) > 0 && !_dropNoticeDismissed) ...[
          const SizedBox(height: NasTokens.spaceSm),
          _dropNotice(_state!.droppedTrips),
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
        const SizedBox(height: NasTokens.spaceLg),
      ],
    );
  }

  Widget _header(PhotoJourneyTripList data) {
    final style = context.nasStyle;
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
                  tr('photo.journey.hint'),
                  style: TextStyle(fontSize: NasTokens.fontCaption, color: context.nasTextSecondary),
                ),
              ],
            ),
          ),
          const SizedBox(width: 12),
          Column(
            crossAxisAlignment: CrossAxisAlignment.end,
            children: [
              Text(
                '${data.total}',
                style: const TextStyle(fontSize: 22, fontWeight: FontWeight.w700, height: 1.1),
              ),
              Text(
                tr('photo.journey.tripsLabel'),
                style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
              ),
            ],
          ),
        ],
      ),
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

  /// 多选状态条：替换掉筛选栏，避免「正在选」和「筛选」抢一行的注意力
  Widget _selectBar() {
    return Row(
      children: [
        Text(
          tr('photo.journey.merge.selected', {'count': '${_selected.length}'}),
          style: const TextStyle(fontSize: 13, fontWeight: FontWeight.w600),
        ),
        const SizedBox(width: 12),
        FilledButton.tonalIcon(
          onPressed: _selected.length >= 2 && !_busy ? _mergeSelected : null,
          icon: _busy
              ? const SizedBox(width: 14, height: 14, child: CircularProgressIndicator(strokeWidth: 2))
              : const Icon(Icons.merge_type, size: 16),
          label: Text(tr('photo.journey.action.merge')),
        ),
        const SizedBox(width: 8),
        TextButton(
          onPressed: _busy ? null : _exitSelect,
          child: Text(tr('photo.journey.action.cancel')),
        ),
        const Spacer(),
        Text(
          tr('photo.journey.select.hint'),
          style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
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
        const Spacer(),
        Text(
          tr('photo.journey.tapHint'),
          style: TextStyle(fontSize: 11, color: context.nasTextSecondary),
        ),
      ],
    );
  }

  Widget _tripCard(PhotoJourneyTripSummary trip) {
    final style = context.nasStyle;
    final cover = trip.coverPath.isEmpty ? null : _media.thumbnail(trip.coverPath, size: 640);
    final selected = _selected.contains(trip.id);
    return Material(
      color: style.panelColor,
      borderRadius: BorderRadius.circular(14),
      clipBehavior: Clip.antiAlias,
      shape: selected
          ? RoundedRectangleBorder(
              borderRadius: BorderRadius.circular(14),
              side: BorderSide(color: Theme.of(context).colorScheme.primary, width: 2),
            )
          : null,
      child: GestureDetector(
        onLongPress: () => _toggleSelect(trip),
        child: InkWell(
          onTap: () => _selecting ? _toggleSelect(trip) : _open(trip),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.stretch,
            children: [
              Stack(
                children: [
                  AspectRatio(
                    aspectRatio: 16 / 9,
                    child: NasCoverImage(
                      url: cover,
                      headers: ApiSession.instance.authHeaders,
                      cacheWidth: 640,
                      borderRadius: 0,
                      icon: Icons.landscape_outlined,
                    ),
                  ),
                  Positioned(
                    left: 10,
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
                  Positioned(
                    right: 6,
                    bottom: 4,
                    child: _selecting
                        ? Padding(
                            padding: const EdgeInsets.all(6),
                            child: Icon(
                              selected ? Icons.check_circle : Icons.radio_button_unchecked,
                              size: 22,
                              color: selected ? Theme.of(context).colorScheme.primary : Colors.white70,
                            ),
                          )
                        : _menu(trip),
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
      ),
    );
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
