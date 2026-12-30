import 'dart:async';
import 'dart:convert';
import 'dart:io';

import 'package:file_selector/file_selector.dart';
import 'package:nas_ui/nas_ui.dart';

import 'sync_fs.dart';

/// 桌面 / 移动端实现：真实读写本地目录。
class IoSyncFs implements SyncFs {
  const IoSyncFs();

  @override
  bool get canSync => true;

  @override
  Future<String> resolveDeviceId() async {
    try {
      if (Platform.isWindows) {
        final r = await Process.run('reg', [
          'query',
          r'HKLM\SOFTWARE\Microsoft\Cryptography',
          '/v',
          'MachineGuid',
        ], runInShell: false).timeout(const Duration(seconds: 6));
        final m = RegExp(r'MachineGuid\s+(.{8}-.{4}-.{4}-.{4}-.{12})')
            .firstMatch('${r.stdout}');
        if (m != null) return 'win-${m.group(1)!.toLowerCase()}';
      } else if (Platform.isMacOS) {
        final r = await Process.run(
          'ioreg',
          ['-rd1', '-c', 'IOPlatformExpertDevice'],
        ).timeout(const Duration(seconds: 6));
        final m = RegExp(r'"IOPlatformUUID"\s*=\s*"([^"]+)"')
            .firstMatch('${r.stdout}');
        if (m != null) return 'mac-${m.group(1)!.toLowerCase()}';
      } else if (Platform.isLinux) {
        final id = await File('/etc/machine-id').readAsString();
        final v = id.trim();
        if (v.isNotEmpty) return 'linux-$v';
      }
    } catch (_) {
      // 读不到就用主机名兜底：宁可重复也要能同步
    }
    return 'host-${_hostName().toLowerCase()}';
  }

  @override
  Future<String> resolveDeviceName() async => _hostName();

  String _hostName() {
    if (Platform.isWindows) {
      final name = Platform.environment['COMPUTERNAME'];
      if (name != null && name.isNotEmpty) return name;
    }
    final name = Platform.localHostname;
    return name.isEmpty ? 'device' : name;
  }

  @override
  Future<String?> pickDirectory() async {
    try {
      return await getDirectoryPath(confirmButtonText: tr('common.select'));
    } catch (_) {
      return null;
    }
  }

  @override
  Future<String> homeDir() async {
    final env = Platform.environment;
    final home = Platform.isWindows
        ? (env['USERPROFILE'] ?? '')
        : (env['HOME'] ?? '');
    return home.replaceAll('\\', '/');
  }

  @override
  Future<List<SyncRootItem>> roots() async {
    final out = <SyncRootItem>[];
    if (Platform.isWindows) {
      // A/B 跳过：没装软驱的机器上探测会卡住（与服务端 listDrives 同口径）
      for (var code = 67; code <= 90; code += 1) {
        final letter = String.fromCharCode(code);
        try {
          if (Directory('$letter:/').existsSync()) {
            out.add(SyncRootItem(path: '$letter:/', label: '$letter:'));
          }
        } catch (_) {
          // 没权限 / 未挂载：跳过
        }
      }
    } else {
      out.add(const SyncRootItem(path: '/', label: '/'));
    }
    final home = await homeDir();
    if (home.isNotEmpty) {
      final label = baseNameOf(home);
      out.add(
        SyncRootItem(
          path: home.endsWith('/') ? home : '$home/',
          label: label.isEmpty ? home : label,
          kind: 'home',
        ),
      );
    }
    return out;
  }

  @override
  Future<List<SyncDirNode>> listFolders(String abs) async {
    if (abs.trim().isEmpty) return const [];
    final out = <SyncDirNode>[];
    try {
      await for (final e in Directory(abs).list(followLinks: false)) {
        if (e is! Directory) continue;
        final name = baseNameOf(e.path);
        if (name.isEmpty) continue;
        out.add(SyncDirNode(name: name, path: name));
      }
    } catch (e) {
      throw SyncFsError('denied', '$e');
    }
    out.sort((a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()));
    return out;
  }

  @override
  Future<String> createDir(String parentAbs, String name) async {
    if (!isValidDirName(name)) throw const SyncFsError('nameInvalid');
    final abs = joinAbs(parentAbs, name.trim());
    final dir = Directory(abs);
    if (await dir.exists()) throw const SyncFsError('nameExists');
    try {
      await dir.create();
    } on FileSystemException catch (e) {
      throw SyncFsError(
        e.osError?.errorCode == 17 || e.osError?.errorCode == 183
            ? 'nameExists'
            : 'other',
        e.message,
      );
    }
    return abs;
  }

  @override
  Future<String> renameDir(String abs, String name) async {
    if (!isValidDirName(name)) throw const SyncFsError('nameInvalid');
    final src = Directory(abs);
    if (!await src.exists()) throw const SyncFsError('notFound');
    final target = joinAbs(
      abs.trim().replaceAll('\\', '/').replaceAll(RegExp(r'/[^/]+$'), ''),
      name.trim(),
    );
    if (target == abs.trim().replaceAll('\\', '/')) return abs;
    if (await Directory(target).exists()) throw const SyncFsError('nameExists');
    try {
      await src.rename(target);
    } on FileSystemException catch (e) {
      throw SyncFsError(
        e.osError?.errorCode == 17 || e.osError?.errorCode == 183
            ? 'nameExists'
            : 'other',
        e.message,
      );
    }
    return target;
  }

  @override
  Future<List<SyncLocalEntry>> scan(
    String root, {
    List<String> include = const [],
    List<String> exclude = const [],
    SyncFilterConfig filter = const SyncFilterConfig(),
    int limit = 0,
  }) async {
    final dir = Directory(root);
    if (!await dir.exists()) {
      throw FileSystemException(tr('sync.dirMissing'), root);
    }
    // 规则只编译一次：几百条规则 × 几万个文件的逐个 RegExp 构造会明显拖慢扫描
    final rules = SyncRuleSet(include: include, exclude: exclude);
    final out = <SyncLocalEntry>[];
    await for (final entity in dir.list(recursive: true, followLinks: false)) {
      if (entity is! File) continue;
      final rel = normalizeRel(
        entity.path.substring(root.length).replaceAll(RegExp(r'^[/\\]+'), ''),
      );
      if (rel.isEmpty) continue;
      if (!rules.allows(rel)) continue;
      try {
        final st = await entity.stat();
        if (filterExcluded(rel, st.size, filter)) continue;
        out.add(
          SyncLocalEntry(
            path: rel,
            size: st.size,
            mtimeMs: st.modified.millisecondsSinceEpoch,
          ),
        );
        if (limit > 0 && out.length >= limit) break;
      } catch (_) {
        // 扫描期间被删除 / 占用：跳过，服务端下一轮会重新判定
      }
    }
    out.sort((a, b) => a.path.compareTo(b.path));
    return out;
  }

  @override
  Future<List<SyncDirNode>> listDirs(String root, {int limit = 500}) async {
    if (root.trim().isEmpty) return const [];
    final out = <SyncDirNode>[];
    try {
      await for (final e
          in Directory(root).list(followLinks: false)) {
        if (e is! Directory) continue;
        final rel = normalizeRel(
          e.path.substring(root.length).replaceAll(RegExp(r'^[/\\]+'), ''),
        );
        if (rel.isEmpty) continue;
        final name = rel.split('/').last;
        out.add(SyncDirNode(name: name, path: rel));
        if (out.length >= limit) break;
      }
    } catch (_) {
      return const [];
    }
    out.sort(
      (a, b) => a.name.toLowerCase().compareTo(b.name.toLowerCase()),
    );
    return out;
  }

  @override
  @override
  Future<int> sizeOf(String path) async => File(path).length();

  @override
  Future<List<int>> readChunk(String path, int start, int end) async {
    final file = File(path);
    final raf = await file.open();
    try {
      await raf.setPosition(start);
      return await raf.read(end - start);
    } finally {
      await raf.close();
    }
  }

  @override
  Future<void> download({
    required Uri uri,
    required Map<String, String> headers,
    required String localPath,
    required int mtimeMs,
    required void Function(int received) onProgress,
    required bool Function() cancelled,
  }) async {
    final client = HttpClient();
    final target = File(localPath);
    final tmp = File('$localPath.synctmp');
    IOSink? sink;
    try {
      await target.parent.create(recursive: true);
      if (await tmp.exists()) await tmp.delete();

      final req = await client.getUrl(uri).timeout(const Duration(seconds: 30));
      headers.forEach((k, v) => req.headers.set(k, v));
      final res = await req.close().timeout(const Duration(minutes: 30));
      if (res.statusCode != 200) {
        throw HttpException('HTTP ${res.statusCode}', uri: uri);
      }

      sink = tmp.openWrite();
      var received = 0;
      await for (final chunk in res) {
        if (cancelled()) throw const _SyncCancelled();
        sink.add(chunk);
        received += chunk.length;
        onProgress(received);
      }
      await sink.flush();
      await sink.close();
      sink = null;

      if (await target.exists()) await target.delete();
      await tmp.rename(localPath);
      if (mtimeMs > 0) {
        try {
          await File(localPath)
              .setLastModified(DateTime.fromMillisecondsSinceEpoch(mtimeMs));
        } catch (_) {
          // 时间对齐失败不阻断（下一轮最多多传一次）
        }
      }
    } catch (_) {
      try {
        await sink?.flush();
      } catch (_) {}
      try {
        await sink?.close();
      } catch (_) {}
      try {
        if (await tmp.exists()) await tmp.delete();
      } catch (_) {}
      rethrow;
    } finally {
      client.close(force: true);
    }
  }

  @override
  Future<void> deleteLocal(String path) async {
    final f = File(path);
    if (await f.exists()) await f.delete();
  }

  @override
  Future<bool> exists(String path) => File(path).exists();

  @override
  Future<String?> readTextFile(String absPath, {int maxBytes = 262144}) async {
    RandomAccessFile? raf;
    try {
      final f = File(absPath);
      if (!await f.exists()) return null;
      final length = await f.length();
      final toRead = length > maxBytes ? maxBytes : length;
      raf = await f.open();
      final bytes = await raf.read(toRead);
      return utf8.decode(bytes, allowMalformed: true);
    } catch (_) {
      return null;
    } finally {
      try {
        await raf?.close();
      } catch (_) {}
    }
  }

  @override
  Future<String?> svnIgnoreProperty(String rootDir) async {
    try {
      final root = rootDir.trim().replaceAll(RegExp(r'[/\\]+$'), '');
      if (root.isEmpty) return null;
      final dotSvn = Directory('$root${Platform.pathSeparator}.svn');
      if (!await dotSvn.exists()) return null;
      final r = await Process.run(
        'svn',
        ['propget', '--non-interactive', 'svn:ignore', root],
        stdoutEncoding: utf8,
        stderrEncoding: utf8,
      ).timeout(const Duration(seconds: 4));
      if (r.exitCode != 0) return null;
      final text = '${r.stdout}'.trim();
      return text.isEmpty ? null : text;
    } catch (_) {
      return null;
    }
  }
}

class _SyncCancelled implements Exception {
  const _SyncCancelled();
  @override
  String toString() => 'sync_cancelled';
}

SyncFs createPlatformSyncFs() => const IoSyncFs();
