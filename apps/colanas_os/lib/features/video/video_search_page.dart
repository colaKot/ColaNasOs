import 'dart:async';

import 'package:material_ui/material_ui.dart';
import 'package:nas_core/nas_core.dart';
import 'package:nas_ui/nas_ui.dart';

import '../../core/session.dart';
import 'cola_video_detail_page.dart' show openVideoDetail;
import 'detail/video_detail_router.dart';
import 'actor_avatar.dart';
import 'video_card.dart' show videoPosterUrl, videoArtHeaders;
import 'video_jp_pages.dart' show openVideoJpActor;
import 'video_series_detail_page.dart' show openVideoSeries;

/// 影视模块**唯一**的搜索入口。
///
/// 以前每个页面各写一个 `TextField`：电影库只搜电影、剧库只搜剧名、演员页在
/// 已加载的数组里过滤 —— 同一个关键词在不同页面得到不同结果，用户要找「这个
/// 演员还有什么片」得先想清楚该在哪个库搜。
///
/// 现在所有页面都摆这个控件，外观固定、行为固定：点一下就进统一搜索页，
/// 一次搜完片名 / 原名 / 番号 / 文件名 / 剧名 / 演员，跨所有库。
class VideoSearchBar extends StatelessWidget {
  const VideoSearchBar({super.key, this.height = 36, this.hintText});

  final double height;

  /// 缺省用统一的全局搜索提示，个别页面需要更具体的文案时再传
  final String? hintText;

  @override
  Widget build(BuildContext context) {
    final style = context.nasStyle;
    return SizedBox(
      height: height,
      child: Material(
        color: style.panelColor,
        borderRadius: BorderRadius.circular(6),
        child: InkWell(
          borderRadius: BorderRadius.circular(6),
          onTap: () => openVideoSearch(context),
          child: Ink(
            decoration: BoxDecoration(
              borderRadius: BorderRadius.circular(6),
              border: Border.all(color: style.panelBorderColor),
            ),
            child: Row(
              children: [
                const SizedBox(width: 10),
                Icon(
                  Icons.search,
                  size: 18,
                  color: context.nasTextSecondary,
                ),
                const SizedBox(width: 8),
                Expanded(
                  child: Text(
                    hintText ?? tr('video.search.globalHint'),
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: TextStyle(
                      fontSize: NasTokens.fontCaption,
                      color: context.nasTextSecondary,
                    ),
                  ),
                ),
                const SizedBox(width: 8),
              ],
            ),
          ),
        ),
      ),
    );
  }
}

/// 打开统一搜索页（影视壳挂载时叠三级页，否则整页 push）。
///
/// tag 固定：连点两下也只叠一层，回退一次就回到原来的列表页。
Future<void> openVideoSearch(
  BuildContext context, {
  String initialQuery = '',
}) {
  final query = initialQuery.trim();
  final router = VideoDetailRouter.instance;
  if (router.embeddableFrom(context)) {
    router.open(
      VideoDetailEntry(
        tag: 'search',
        build: (_) => VideoSearchPage(embedded: true, initialQuery: query),
      ),
    );
    return Future<void>.value();
  }
  return Navigator.of(context).push(
    MaterialPageRoute<void>(
      builder: (_) => VideoSearchPage(initialQuery: query),
    ),
  );
}

/// 影视全局搜索页。
class VideoSearchPage extends StatefulWidget {
  const VideoSearchPage({
    super.key,
    this.embedded = false,
    this.initialQuery = '',
  });

  final bool embedded;
  final String initialQuery;

  @override
  State<VideoSearchPage> createState() => _VideoSearchPageState();
}

class _VideoSearchPageState extends State<VideoSearchPage> {
  /// 边打边搜的防抖：250ms。再短会把「沙」「沙丘」各发一次，
  /// 再长（比如 600ms）打字快的人会以为没反应。
  static const _debounceMs = 250;

  final _ctrl = TextEditingController();
  final _focus = FocusNode(debugLabel: 'video-search-input');
  Timer? _debounce;

  bool _loading = false;
  String? _error;
  String _q = '';
  VideoSearchResponse? _res;

  @override
  void initState() {
    super.initState();
    _ctrl.text = widget.initialQuery;
    _q = widget.initialQuery.trim();
    // NasSearchField 只暴露回车 / 清除，边打边搜要靠 controller 监听
    _ctrl.addListener(_onTextChanged);
    if (_q.isNotEmpty) {
      _run();
    }
    // 进搜索页就是为了打字：桌面/大屏直接给焦点；手机交给用户点（避免
    // 一进来软键盘就把结果盖住）。
    WidgetsBinding.instance.addPostFrameCallback((_) {
      if (!mounted) return;
      if (MediaQuery.sizeOf(context).width >= 600) _focus.requestFocus();
    });
  }

  @override
  void dispose() {
    _debounce?.cancel();
    _ctrl.removeListener(_onTextChanged);
    _ctrl.dispose();
    _focus.dispose();
    super.dispose();
  }

  void _onTextChanged() => _onChanged(_ctrl.text);

  void _onChanged(String raw) {
    final next = raw.trim();
    if (next == _q) return;
    _q = next;
    _debounce?.cancel();
    if (next.isEmpty) {
      setState(() {
        _loading = false;
        _error = null;
        _res = null;
      });
      return;
    }
    _debounce = Timer(const Duration(milliseconds: _debounceMs), _run);
  }

  Future<void> _run() async {
    final term = _q;
    if (term.isEmpty) return;
    setState(() {
      _loading = true;
      _error = null;
    });
    try {
      final res = await ApiSession.instance.client.videoSearch(
        q: term,
        limit: 12,
      );
      if (!mounted || _q != term) return;
      setState(() {
        _res = res;
        _loading = false;
      });
    } catch (e) {
      if (!mounted || _q != term) return;
      setState(() {
        _error = tr('video.search.failed', {'error': '$e'});
        _loading = false;
      });
    }
  }

  String _artUrl(String? id) {
    if (id == null || id.isEmpty) return '';
    final base = ApiSession.instance.baseUrl;
    return '$base/api/v1/video/art?id=${Uri.encodeComponent(id)}&kind=poster&size=240';
  }

  @override
  Widget build(BuildContext context) {
    final body = Column(
      children: [
        Padding(
          padding: const EdgeInsets.fromLTRB(
            NasTokens.spaceMd,
            NasTokens.spaceSm,
            NasTokens.spaceMd,
            NasTokens.spaceXs,
          ),
          child: NasSearchField(
            controller: _ctrl,
            focusNode: _focus,
            hintText: tr('video.search.globalHint'),
            onSubmitted: (v) {
              _onChanged(v);
              _debounce?.cancel();
              _run();
            },
            onClear: () {
              setState(() {
                _q = '';
                _res = null;
                _error = null;
                _loading = false;
              });
            },
          ),
        ),
        Expanded(child: _body()),
      ],
    );
    if (widget.embedded) return body;
    return Scaffold(
      appBar: AppBar(title: Text(tr('video.search.title'))),
      body: body,
    );
  }

  Widget _body() {
    if (_error != null) {
      return NasErrorState(message: _error!, onRetry: _run);
    }
    if (_q.isEmpty) {
      return NasEmptyState(
        title: tr('video.search.title'),
        message: tr('video.search.tip'),
        icon: Icons.manage_search_outlined,
      );
    }
    if (_loading && _res == null) return const NasLoading();
    final res = _res;
    if (res == null) return const NasLoading();
    final empty = res.items.isEmpty && res.series.isEmpty && res.actors.isEmpty;
    if (empty) {
      return NasEmptyState(
        title: tr('video.search.empty', {'q': res.query}),
        message: tr('video.search.tip'),
        icon: Icons.search_off_outlined,
      );
    }
    return ListView(
      padding: const EdgeInsets.fromLTRB(
        NasTokens.spaceMd,
        0,
        NasTokens.spaceMd,
        NasTokens.spaceLg,
      ),
      children: [
        if (res.items.isNotEmpty) ...[
          _sectionTitle(tr('video.search.sectionMovies'), res.items.length),
          for (final item in res.items) _itemRow(item),
        ],
        if (res.series.isNotEmpty) ...[
          _sectionTitle(tr('video.search.sectionSeries'), res.series.length),
          for (final s in res.series) _seriesRow(s),
        ],
        if (res.actors.isNotEmpty) ...[
          _sectionTitle(tr('video.search.sectionActors'), res.actors.length),
          for (final a in res.actors) _actorRow(a),
        ],
      ],
    );
  }

  Widget _sectionTitle(String title, int count) {
    return Padding(
      padding: const EdgeInsets.fromLTRB(2, NasTokens.spaceMd, 2, NasTokens.spaceXs),
      child: Row(
        children: [
          Text(
            title,
            style: const TextStyle(fontWeight: FontWeight.w600),
          ),
          const SizedBox(width: 6),
          Text(
            '$count',
            style: TextStyle(
              fontSize: NasTokens.fontCaption,
              color: context.nasTextSecondary,
            ),
          ),
        ],
      ),
    );
  }

  /// 影片行：竖版封面 + 片名 + 年份 / 文件名
  Widget _itemRow(VideoItem item) {
    final sub = [
      if ((item.year ?? 0) > 0) '${item.year}',
      if (item.code != null && item.code!.trim().isNotEmpty) item.code!,
      item.fileTitle,
    ].where((s) => s.trim().isNotEmpty).join(' · ');
    return _row(
      leading: _poster(videoPosterUrl(item, size: 240)),
      title: item.title,
      subtitle: sub,
      onTap: () => openVideoDetail(context, item),
    );
  }

  Widget _seriesRow(VideoSearchSeriesHit s) {
    return _row(
      leading: _poster(_artUrl(s.posterId ?? s.coverId)),
      title: s.name,
      subtitle: tr('video.search.seriesEpisodes', {'count': '${s.episodes}'}),
      onTap: () => openVideoSeries(
        context,
        name: s.name,
        coverId: s.coverId,
        posterId: s.posterId,
        libraryId: s.libraryId,
        headers: videoArtHeaders,
      ),
    );
  }

  Widget _actorRow(VideoSearchActorHit a) {
    return _row(
      leading: ClipOval(
        child: SizedBox(
          width: 40,
          height: 40,
          child: NasCoverImage(
            url: actorAvatarSrc(a.avatarUrl),
            headers: actorAvatarHeaders(a.avatarUrl),
            icon: Icons.person_outline,
            cacheWidth: 96,
          ),
        ),
      ),
      title: a.name,
      subtitle: tr('video.search.actorWorks', {'count': '${a.count}'}),
      // 带上搜索结果里的头像：演员页首屏直接有图，不用等档案接口
      onTap: () => openVideoJpActor(
        context,
        name: a.name,
        avatarUrl: a.avatarUrl,
      ),
    );
  }

  Widget _poster(String url) {
    return ClipRRect(
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      child: SizedBox(
        width: 40,
        height: 58,
        child: NasCoverImage(
          url: url,
          headers: videoArtHeaders,
          icon: Icons.movie_outlined,
          cacheWidth: 120,
        ),
      ),
    );
  }

  Widget _row({
    required Widget leading,
    required String title,
    required String subtitle,
    required VoidCallback onTap,
  }) {
    return InkWell(
      borderRadius: BorderRadius.circular(NasTokens.radiusSm),
      onTap: onTap,
      child: Padding(
        padding: const EdgeInsets.symmetric(
          horizontal: 4,
          vertical: NasTokens.spaceXs,
        ),
        child: Row(
          children: [
            leading,
            const SizedBox(width: NasTokens.spaceSm),
            Expanded(
              child: Column(
                crossAxisAlignment: CrossAxisAlignment.start,
                children: [
                  Text(
                    title,
                    maxLines: 1,
                    overflow: TextOverflow.ellipsis,
                    style: const TextStyle(fontWeight: FontWeight.w600),
                  ),
                  if (subtitle.isNotEmpty)
                    Text(
                      subtitle,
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
            Icon(
              Icons.chevron_right,
              size: 18,
              color: context.nasTextSecondary,
            ),
          ],
        ),
      ),
    );
  }
}
