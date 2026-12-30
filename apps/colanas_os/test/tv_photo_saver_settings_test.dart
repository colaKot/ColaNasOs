import 'package:colanas_os/core/i18n_setup.dart';
import 'package:colanas_os/core/settings_store.dart';
import 'package:colanas_os/features/tv/photo/tv_photo_saver_settings.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  TestWidgetsFlutterBinding.ensureInitialized();
  setUpAll(() async {
    await initI18n();
  });

  const keys = <String>[
    'tv.photo.saver.source',
    'tv.photo.saver.interval',
    'tv.photo.saver.kenBurns',
    'tv.photo.saver.fade',
  ];

  setUp(() async {
    for (final k in keys) {
      await SettingsStore.instance.setString(k, null);
      await SettingsStore.instance.setInt(k, null);
      await SettingsStore.instance.setBool(k, null);
    }
  });

  tearDown(() async {
    for (final k in keys) {
      await SettingsStore.instance.setString(k, null);
      await SettingsStore.instance.setInt(k, null);
      await SettingsStore.instance.setBool(k, null);
    }
  });

  test('默认值', () {
    final s = TvPhotoSaverSettings.load();
    expect(s.source, TvSaverSource.all);
    expect(s.intervalSec, 8);
    expect(s.kenBurns, isTrue);
    expect(s.fade, isTrue);
  });

  test('非法值回落默认', () async {
    final store = SettingsStore.instance;
    await store.setString('tv.photo.saver.source', 'bogus');
    await store.setInt('tv.photo.saver.interval', 7);
    await store.setString('tv.photo.saver.kenBurns', 'x');
    final s = TvPhotoSaverSettings.load();
    expect(s.source, TvSaverSource.all);
    expect(s.intervalSec, 8);
    expect(s.kenBurns, isTrue);
    expect(s.fade, isTrue);
  });

  test('save 后四键可读回', () async {
    const s = TvPhotoSaverSettings(
      source: TvSaverSource.people,
      intervalSec: 15,
      kenBurns: false,
      fade: false,
    );
    await s.save();
    final store = SettingsStore.instance;
    expect(store.getString('tv.photo.saver.source'), 'people');
    expect(store.getInt('tv.photo.saver.interval'), 15);
    expect(store.getBool('tv.photo.saver.kenBurns'), isFalse);
    expect(store.getBool('tv.photo.saver.fade'), isFalse);
    final loaded = TvPhotoSaverSettings.load();
    expect(loaded.source, TvSaverSource.people);
    expect(loaded.intervalSec, 15);
    expect(loaded.kenBurns, isFalse);
    expect(loaded.fade, isFalse);
  });

  test('nextInterval 8→15→30→5→8', () {
    var s = const TvPhotoSaverSettings(intervalSec: 8);
    final seen = <int>[];
    for (var i = 0; i < 4; i += 1) {
      s = s.nextInterval();
      seen.add(s.intervalSec);
    }
    expect(seen, [15, 30, 5, 8]);
  });

  test('summary 含来源与秒数，来源枚举齐全', () {
    const s = TvPhotoSaverSettings(
      source: TvSaverSource.journey,
      intervalSec: 15,
    );
    final text = s.summary();
    expect(text, contains('最近旅程'));
    expect(text, contains('15'));
    expect(TvSaverSource.values.length, 4);
    for (final source in TvSaverSource.values) {
      expect(tvSaverSourceLabel(source), isNotEmpty);
      expect(tvSaverSourceHint(source), isNotEmpty);
    }
  });
}