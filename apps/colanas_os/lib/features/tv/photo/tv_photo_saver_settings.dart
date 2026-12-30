import 'package:nas_ui/nas_ui.dart';

import '../../../core/settings_store.dart';

/// 屏保照片来源。
enum TvSaverSource { all, journey, onThisDay, people }

String tvSaverSourceLabel(TvSaverSource source) => switch (source) {
  TvSaverSource.all => tr('tv.photo.saver.all'),
  TvSaverSource.journey => tr('tv.photo.saver.journey'),
  TvSaverSource.onThisDay => tr('tv.photo.saver.onThisDay'),
  TvSaverSource.people => tr('tv.photo.saver.people'),
};

String tvSaverSourceHint(TvSaverSource source) => switch (source) {
  TvSaverSource.all => tr('tv.photo.saver.allHint'),
  TvSaverSource.journey => tr('tv.photo.saver.journeyHint'),
  TvSaverSource.onThisDay => tr('tv.photo.saver.onThisDayHint'),
  TvSaverSource.people => tr('tv.photo.saver.peopleHint'),
};

/// 屏保中心 / 「我的」共用的设置模型，落盘到 [SettingsStore]。
class TvPhotoSaverSettings {
  const TvPhotoSaverSettings({
    this.source = TvSaverSource.all,
    this.intervalSec = 8,
    this.kenBurns = true,
    this.fade = true,
  });

  final TvSaverSource source;
  final int intervalSec;
  final bool kenBurns;
  final bool fade;

  static const List<int> intervalOptions = <int>[5, 8, 15, 30];

  static const String _kSource = 'tv.photo.saver.source';
  static const String _kInterval = 'tv.photo.saver.interval';
  static const String _kKenBurns = 'tv.photo.saver.kenBurns';
  static const String _kFade = 'tv.photo.saver.fade';

  /// 稳定读取当前设置；非法 / 缺失值回落默认值。
  static TvPhotoSaverSettings load() {
    final store = SettingsStore.instance;
    final rawSource = store.getString(_kSource);
    final TvSaverSource source = TvSaverSource.values.firstWhere(
      (v) => v.name == rawSource,
      orElse: () => TvSaverSource.all,
    );
    final rawInterval = store.getInt(_kInterval);
    final int interval =
        rawInterval != null && intervalOptions.contains(rawInterval)
            ? rawInterval
            : 8;
    return TvPhotoSaverSettings(
      source: source,
      intervalSec: interval,
      kenBurns: store.getBool(_kKenBurns) ?? true,
      fade: store.getBool(_kFade) ?? true,
    );
  }

  Future<void> save() async {
    final store = SettingsStore.instance;
    await store.setString(_kSource, source.name);
    await store.setInt(_kInterval, intervalSec);
    await store.setBool(_kKenBurns, kenBurns);
    await store.setBool(_kFade, fade);
  }

  TvPhotoSaverSettings copyWith({
    TvSaverSource? source,
    int? intervalSec,
    bool? kenBurns,
    bool? fade,
  }) {
    return TvPhotoSaverSettings(
      source: source ?? this.source,
      intervalSec: intervalSec ?? this.intervalSec,
      kenBurns: kenBurns ?? this.kenBurns,
      fade: fade ?? this.fade,
    );
  }

  /// 间隔循环：5 → 8 → 15 → 30 → 5。非法当前值先归一到 8 再取下一个（15）。
  TvPhotoSaverSettings nextInterval() {
    final int current = intervalOptions.contains(intervalSec) ? intervalSec : 8;
    final int next =
        intervalOptions[(intervalOptions.indexOf(current) + 1) %
            intervalOptions.length];
    return copyWith(intervalSec: next);
  }

  /// 「我的」页右侧摘要，如「全部照片 · 每 8 秒」。
  String summary() => tr('tv.photo.saver.summary', {
    'source': tvSaverSourceLabel(source),
    'sec': intervalSec,
  });
}