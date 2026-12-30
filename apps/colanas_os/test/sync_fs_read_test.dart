import 'dart:io';

import 'package:colanas_os/features/sync/sync_fs_io.dart';
import 'package:flutter_test/flutter_test.dart';

void main() {
  test('IoSyncFs.readTextFile 读取 UTF-8 文本并按 maxBytes 截断', () async {
    final dir = await Directory.systemTemp.createTemp('colanas_ignore_');
    addTearDown(() => dir.delete(recursive: true));
    final f = File('${dir.path}/.gitignore');
    await f.writeAsString('node_modules/\n*.log\n');
    const fs = IoSyncFs();
    expect(await fs.readTextFile(f.path), contains('node_modules/'));
    expect(await fs.readTextFile(f.path, maxBytes: 5), 'node_');
  });

  test('IoSyncFs.readTextFile 文件不存在返回 null', () async {
    const fs = IoSyncFs();
    expect(await fs.readTextFile('/definitely/not/exist/.gitignore'), isNull);
  });

  test('IoSyncFs.svnIgnoreProperty 非工作副本返回 null', () async {
    final dir = await Directory.systemTemp.createTemp('colanas_svn_');
    addTearDown(() => dir.delete(recursive: true));
    const fs = IoSyncFs();
    expect(await fs.svnIgnoreProperty(dir.path), isNull);
  });
}
