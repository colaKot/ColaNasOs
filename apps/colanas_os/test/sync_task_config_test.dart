import 'package:flutter_test/flutter_test.dart';

import 'package:colanas_os/features/sync/sync_engine.dart';
import 'package:colanas_os/features/sync/sync_fs.dart';

void main() {
  group('SyncTaskConfig', () {
    test('默认间隔是 10 分钟（2026-12-11 起，此前是 30）', () {
      expect(const SyncTaskConfig().intervalMinutes, 10);
      expect(SyncTaskConfig.fromJson(null).intervalMinutes, 10);
      // 显式 0 = 仅手动，不能被缺省值覆盖
      expect(
        SyncTaskConfig.fromJson(<String, dynamic>{'intervalMinutes': 0})
            .intervalMinutes,
        0,
      );
    });

    test('versioning 往返不丢字段', () {
      const cfg = SyncTaskConfig(
        intervalMinutes: 5,
        conflictStrategy: 'prefer_newer',
        versioning: SyncVersioningConfig(
          enabled: true,
          keepCount: 3,
          keepDays: 0,
          maxTotalMB: 2048,
        ),
      );
      final back = SyncTaskConfig.fromJson(cfg.toJson());
      expect(back.intervalMinutes, 5);
      expect(back.conflictStrategy, 'prefer_newer');
      expect(back.versioning.enabled, true);
      expect(back.versioning.keepCount, 3);
      expect(back.versioning.keepDays, 0);
      expect(back.versioning.maxTotalMB, 2048);
    });

    test('老任务没有 versioning 字段 ⇒ 关闭且用默认上限', () {
      final cfg = SyncTaskConfig.fromJson(<String, dynamic>{
        'intervalMinutes': 30,
        'conflictStrategy': 'manual',
      });
      expect(cfg.versioning.enabled, false);
      expect(cfg.versioning.keepCount, 10);
      expect(cfg.versioning.keepDays, 30);
      expect(cfg.versioning.maxTotalMB, 5120);
    });

    test('越界值被夹到合法区间', () {
      final cfg = SyncVersioningConfig.fromJson(<String, dynamic>{
        'enabled': true,
        'keepCount': 999,
        'keepDays': -5,
        'maxTotalMB': 999999,
      });
      expect(cfg.keepCount, 100);
      expect(cfg.keepDays, 0);
      expect(cfg.maxTotalMB, 102400);
    });
  });

  group('目录弹窗的路径工具', () {
    test('isValidDirName 挡住分隔符与空名', () {
      expect(isValidDirName('照片'), true);
      expect(isValidDirName('  a b  '), true);
      expect(isValidDirName(''), false);
      expect(isValidDirName('   '), false);
      expect(isValidDirName('a/b'), false);
      expect(isValidDirName(r'a\b'), false);
      expect(isValidDirName('..'), false);
    });

    test('joinAbs / baseNameOf 处理盘符与尾斜杠', () {
      expect(joinAbs('D:/Photos', '2024'), 'D:/Photos/2024');
      expect(joinAbs('D:/Photos/', '/2024'), 'D:/Photos/2024');
      // 反向斜杠也归一成 POSIX 风格（远端接口只认 /）
      expect(joinAbs(r'D:\Photos', '2024'), 'D:/Photos/2024');
      expect(joinAbs('', 'x'), 'x');
      expect(baseNameOf('D:/a/b'), 'b');
      expect(baseNameOf('D:/'), 'D:');
    });
  });
}
