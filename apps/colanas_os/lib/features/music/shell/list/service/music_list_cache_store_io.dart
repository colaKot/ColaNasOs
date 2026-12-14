import 'dart:convert';
import 'dart:io';

import 'package:path_provider/path_provider.dart';

/// 歌单列表缓存的文件后端（桌面 / 移动）。
///
/// 一个键一个 JSON 文件，文件名用键的 base64url（键里全是字母数字和 `-`，
/// 已经很安全，这里再编码一次避免大小写与分隔符在 Windows 上出岔子）。
///
/// 上限：300 个文件 / 20 MB / 7 天。超了按最近修改时间淘汰最旧的 ——
/// 缓存只是"先画出来"的手段，丢了最多回到原来的等待，不能反过来占满磁盘。
class MusicListCacheStore {
  MusicListCacheStore._();

  static final MusicListCacheStore instance = MusicListCacheStore._();

  static const int _maxFiles = 300;
  static const int _maxBytes = 20 * 1024 * 1024;
  static const Duration _maxAge = Duration(days: 7);

  Directory? _dir;
  int _writesSincePrune = 0;

  Future<Directory> _ensureDir() async {
    final cached = _dir;
    if (cached != null) return cached;
    final base = await getApplicationSupportDirectory();
    final dir = Directory('${base.path}${Platform.pathSeparator}music-list-cache');
    if (!await dir.exists()) await dir.create(recursive: true);
    _dir = dir;
    return dir;
  }

  String _fileName(String key) {
    final encoded = base64Url.encode(utf8.encode(key)).replaceAll('=', '');
    return '${encoded.substring(0, encoded.length > 180 ? 180 : encoded.length)}.json';
  }

  Future<Map<String, dynamic>?> load(String key) async {
    final dir = await _ensureDir();
    final file = File('${dir.path}${Platform.pathSeparator}${_fileName(key)}');
    if (!await file.exists()) return null;
    try {
      final text = await file.readAsString();
      final decoded = jsonDecode(text);
      if (decoded is Map) return Map<String, dynamic>.from(decoded);
      return null;
    } catch (_) {
      // 半截文件 / 编码坏了：删掉当没缓存，下次重新写
      try {
        await file.delete();
      } catch (_) {}
      return null;
    }
  }

  Future<void> save(String key, Map<String, dynamic> json) async {
    final dir = await _ensureDir();
    final file = File('${dir.path}${Platform.pathSeparator}${_fileName(key)}');
    final text = jsonEncode(json);
    final tmp = File('${file.path}.part');
    await tmp.writeAsString(text, flush: true);
    await tmp.rename(file.path);
    _writesSincePrune += 1;
    if (_writesSincePrune >= 20) {
      _writesSincePrune = 0;
      await prune();
    }
  }

  Future<void> remove(String key) async {
    final dir = await _ensureDir();
    final file = File('${dir.path}${Platform.pathSeparator}${_fileName(key)}');
    if (await file.exists()) {
      try {
        await file.delete();
      } catch (_) {}
    }
  }

  Future<void> clear() async {
    final dir = await _ensureDir();
    await for (final entity in dir.list()) {
      if (entity is File) {
        try {
          await entity.delete();
        } catch (_) {}
      }
    }
  }

  /// 过期 + 超量一起处理，一次遍历搞定。
  Future<void> prune() async {
    final dir = await _ensureDir();
    final files = <File>[];
    final stats = <File, FileStat>{};
    var total = 0;
    final now = DateTime.now();
    await for (final entity in dir.list()) {
      if (entity is! File) continue;
      if (entity.path.endsWith('.part')) {
        try {
          await entity.delete();
        } catch (_) {}
        continue;
      }
      final stat = await entity.stat();
      if (now.difference(stat.modified) > _maxAge) {
        try {
          await entity.delete();
        } catch (_) {}
        continue;
      }
      files.add(entity);
      stats[entity] = stat;
      total += stat.size;
    }
    if (files.length <= _maxFiles && total <= _maxBytes) return;
    files.sort((a, b) => stats[a]!.modified.compareTo(stats[b]!.modified));
    var count = files.length;
    for (final file in files) {
      if (count <= _maxFiles && total <= _maxBytes) break;
      final size = stats[file]!.size;
      try {
        await file.delete();
        count -= 1;
        total -= size;
      } catch (_) {}
    }
  }
}

final MusicListCacheStore musicListCacheStore = MusicListCacheStore.instance;
