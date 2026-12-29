import 'package:colanas_os/features/tv/photo/tv_photo_grid.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_home.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_widgets.dart';
import 'package:colanas_os/features/tv/tv_focus.dart';
import 'package:material_ui/material_ui.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:nas_core/nas_core.dart';

PhotoItem photo(String id, int takenAt, {String mediaKind = 'image'}) =>
    PhotoItem(
      id: id,
      libraryId: 'lib',
      path: '/photos/$id.jpg',
      takenAt: takenAt,
      size: 1024,
      width: 1600,
      height: 1200,
      mime: 'image/jpeg',
      favorite: false,
      mediaKind: mediaKind,
      durationMs: mediaKind == 'video' ? 12000 : null,
      liveKind: '',
    );

PhotoJourneyTripSummary trip() => const PhotoJourneyTripSummary(
  id: 't1',
  title: '26年国庆荔波',
  startAt: 1790812800,
  endAt: 1791158400,
  days: 5,
  nights: 4,
  km: 500,
  photoCount: 95,
  stopCount: 8,
  origin: PhotoJourneyPlace(
    name: '肇庆市',
    city: '肇庆市',
    province: '广东省',
    latitude: 23.05,
    longitude: 112.46,
  ),
  destination: PhotoJourneyPlace(
    name: '黔南布依族苗族自治州',
    city: '黔南',
    province: '贵州省',
    latitude: 26.25,
    longitude: 107.52,
  ),
  placeChain: ['肇庆市', '荔波县'],
  coverPath: '/photos/cover.jpg',
  mode: 'car',
  inferredCount: 0,
  crossCity: true,
  oneDay: false,
  folded: false,
  hidden: false,
  libraryIds: [],
);

Widget wrap(Widget child) => MaterialApp(
  theme: ThemeData.dark(),
  home: Scaffold(
    body: Center(
      child: SizedBox(
        width: 1920,
        height: 1080,
        child: TvMetricsScope(metrics: const TvMetrics(1), child: child),
      ),
    ),
  ),
);

void main() {
  testWidgets('相册首页货架渲染（Hero + 四排 + 行尾入口卡）不报错', (tester) async {
    tester.view.physicalSize = const Size(1920, 1080);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    final first = FocusNode(debugLabel: 'anchor');
    addTearDown(first.dispose);
    final summary = PhotoHomeSummary(
      library: const PhotoHomeLibraryStat(
        photos: 100,
        videos: 2,
        todayNew: 0,
        bytes: 0,
      ),
      heat: const PhotoHomeHeat(
        total: 102,
        activeDays: 1,
        byYear: [
          {'year': 2026, 'count': 102},
        ],
        byDay: [],
        peakMonth: null,
      ),
      footprint: const PhotoHomeFootprint(cities: 0, places: 0, days: 0),
      people: const PhotoHomePeople(
        items: [
          PhotoHomePerson(id: 'p1', name: '老婆', size: 100, coverPath: null),
        ],
        pending: 0,
      ),
      onThisDay: [
        PhotoHomeOnThisDay(
          date: '12-26',
          year: 2025,
          photoCount: 3,
          items: [photo('a', 1766668800)],
        ),
      ],
    );
    final journeyNodes = <String, FocusNode>{};
    final personNodes = <String, FocusNode>{};
    final onThisDayNodes = <String, FocusNode>{};
    final timelineEntry = FocusNode();
    final timelineTopEntry = FocusNode();
    final journeysEntry = FocusNode();
    final peopleEntry = FocusNode();
    addTearDown(() {
      for (final n in [...journeyNodes.values, ...personNodes.values, ...onThisDayNodes.values]) {
        n.dispose();
      }
      timelineEntry.dispose();
      timelineTopEntry.dispose();
      journeysEntry.dispose();
      peopleEntry.dispose();
    });
    var timelineTopTapped = false;

    await tester.pumpWidget(
      wrap(
        TvPhotoHome(
          firstFocusNode: first,
          summary: summary,
          trips: [trip()],
          tripsTotal: 124,
          recent: PhotoTimelineResponse(
            items: [
              for (var i = 0; i < 12; i += 1) photo('r$i', 1766668800 - i * 60),
            ],
            nextCursor: null,
          ),
          summaryFailed: false,
          tripsFailed: false,
          recentFailed: false,
          heroNode: first,
          journeyNodes: journeyNodes,
          personNodes: personNodes,
          onThisDayNodes: onThisDayNodes,
          timelineEntryNode: timelineEntry,
          timelineTopEntryNode: timelineTopEntry,
          journeysEntryNode: journeysEntry,
          peopleEntryNode: peopleEntry,
          onOpenTimeline: () {},
          onOpenTimelineFromTop: () => timelineTopTapped = true,
          onOpenPeopleWall: () {},
          onOpenPerson: (_) {},
          onOpenJourneys: () {},
          onOpenJourney: (_) {},
          onOpenRecent: (_, _) {},
          onOpenOnThisDay: (_) {},
        ),
      ),
    );
    await tester.pump();
    expect(find.byType(TvJourneyHeroCard), findsOneWidget);
    expect(find.byType(TvOnThisDayCard), findsOneWidget);
    expect(find.byType(TvEntryCard), findsNWidgets(3));
    final topEntry = find.byKey(
      const ValueKey<String>('tv-photo-home-timeline-top'),
    );
    expect(topEntry, findsOneWidget);
    await tester.ensureVisible(topEntry);
    await tester.pump();
    await tester.tap(topEntry);
    await tester.pump();
    expect(timelineTopTapped, isTrue);
  });

  testWidgets('按天分组虚拟化网格渲染 130 张（6 列）不报错', (tester) async {
    tester.view.physicalSize = const Size(1920, 1080);
    tester.view.devicePixelRatio = 1.0;
    addTearDown(tester.view.reset);
    final base = DateTime(2026, 12, 20, 12).millisecondsSinceEpoch ~/ 1000;
    final scroll = ScrollController();
    addTearDown(scroll.dispose);
    final nodes = <String, FocusNode>{};
    addTearDown(() {
      for (final n in nodes.values) {
        n.dispose();
      }
    });
    await tester.pumpWidget(
      wrap(
        Scaffold(
          body: SizedBox(
            width: 1700,
            height: 800,
            child: TvPhotoGrid(
              items: [
                for (var i = 0; i < 130; i += 1)
                  photo('g$i', base - i * 3600, mediaKind: i == 3 ? 'video' : 'image'),
              ],
              columns: 6,
              controller: scroll,
              focusNodes: nodes,
              endLabel: '已经是最早的照片了',
              onOpen: (_, _) {},
            ),
          ),
        ),
      ),
    );
    await tester.pump();
    expect(find.byType(TvPhotoRetryRow), findsNothing);
    
    // 向下滚到尾部，确认可以滚（虚拟化列表有内容）
    scroll.jumpTo(scroll.position.maxScrollExtent);
    await tester.pump();
    
    expect(scroll.position.maxScrollExtent, greaterThan(100));
  });
}
