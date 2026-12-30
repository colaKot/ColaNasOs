import 'package:colanas_os/features/tv/photo/tv_photo_transition.dart';
import 'package:flutter_test/flutter_test.dart';
import 'package:material_ui/material_ui.dart';

double _scaleOf(WidgetTester tester) {
  final transform = tester.widget<Transform>(
    find
        .descendant(
          of: find.byType(TvPhotoKenBurns),
          matching: find.byType(Transform),
        )
        .first,
  );
  return transform.transform.getMaxScaleOnAxis();
}

Widget _host(Widget child) => MaterialApp(home: Scaffold(body: child));

void main() {
  testWidgets('TvPhotoCrossfade 切换 key 时同时保留新旧 child 并自动移除旧 child', (tester) async {
    await tester.pumpWidget(_host(const TvPhotoCrossfade(
      switchKey: ValueKey('a'),
      child: SizedBox.expand(child: Text('A')),
    )));
    expect(find.text('A'), findsOneWidget);
    expect(find.text('B'), findsNothing);

    await tester.pumpWidget(_host(const TvPhotoCrossfade(
      switchKey: ValueKey('b'),
      child: SizedBox.expand(child: Text('B')),
    )));
    await tester.pump(const Duration(milliseconds: 80));
    expect(find.text('A'), findsOneWidget);
    expect(find.text('B'), findsOneWidget);

    await tester.pump(const Duration(milliseconds: 300));
    expect(find.text('A'), findsNothing);
    expect(find.text('B'), findsOneWidget);
  });

  testWidgets('TvPhotoKenBurns 随时间推近并在完成时回调一次', (tester) async {
    var done = 0;
    await tester.pumpWidget(_host(TvPhotoKenBurns(
      duration: const Duration(seconds: 1),
      running: true,
      variantSeed: 0,
      onCompleted: () => done += 1,
      child: const SizedBox.expand(key: ValueKey('box')),
    )));
    await tester.pump(const Duration(milliseconds: 10));
    final start = _scaleOf(tester);
    expect(start, closeTo(1.0, 0.005));

    await tester.pump(const Duration(milliseconds: 500));
    final mid = _scaleOf(tester);
    expect(mid, greaterThan(1.015));
    expect(mid, lessThan(1.06));

    await tester.pump(const Duration(milliseconds: 600));
    expect(done, 1);
    expect(_scaleOf(tester), closeTo(1.06, 0.004));
  });

  testWidgets('TvPhotoKenBurns 暂停停住，恢复继续并完成', (tester) async {
    var done = 0;
    Widget build(bool running) => _host(TvPhotoKenBurns(
      duration: const Duration(seconds: 1),
      running: running,
      variantSeed: 1,
      onCompleted: () => done += 1,
      child: const SizedBox.expand(),
    ));
    await tester.pumpWidget(build(true));
    await tester.pump(const Duration(milliseconds: 400));
    await tester.pumpWidget(build(false));
    final frozen = _scaleOf(tester);
    await tester.pump(const Duration(milliseconds: 500));
    expect(_scaleOf(tester), closeTo(frozen, 0.0001));
    expect(done, 0);

    await tester.pumpWidget(build(true));
    await tester.pump(const Duration(milliseconds: 700));
    expect(done, 1);
  });

  testWidgets('TvPhotoKenBurns childKey 变化后从起点重来，旧回调不重复', (tester) async {
    var done = 0;
    Widget build(Key key) => _host(TvPhotoKenBurns(
      childKey: key,
      duration: const Duration(seconds: 1),
      running: true,
      variantSeed: 2, // 1.06 -> 1.0
      onCompleted: () => done += 1,
      child: const SizedBox.expand(),
    ));
    await tester.pumpWidget(build(const ValueKey(1)));
    await tester.pump(const Duration(milliseconds: 400));
    final mid = _scaleOf(tester);
    expect(mid, lessThan(1.06));

    await tester.pumpWidget(build(const ValueKey(2)));
    await tester.pump(const Duration(milliseconds: 10));
    expect(_scaleOf(tester), closeTo(1.06, 0.005));
    expect(done, 0);

    await tester.pump(const Duration(milliseconds: 1100));
    expect(done, 1);
  });

  testWidgets('TvPhotoKenBurns animate=false 不加 Transform 但仍按时完成', (tester) async {
    var done = 0;
    await tester.pumpWidget(_host(TvPhotoKenBurns(
      duration: const Duration(seconds: 1),
      running: true,
      animate: false,
      onCompleted: () => done += 1,
      child: const SizedBox.expand(key: ValueKey('plain')),
    )));
    await tester.pump(const Duration(milliseconds: 500));
    expect(
      find.descendant(
        of: find.byType(TvPhotoKenBurns),
        matching: find.byType(Transform),
      ),
      findsNothing,
    );
    expect(done, 0);
    await tester.pump(const Duration(milliseconds: 600));
    expect(done, 1);
  });
}