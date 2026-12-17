import 'dart:async';

import 'package:material_ui/material_ui.dart';

import '../discover/shell/compat/getx.dart';
import '../discover/shell/compat/i18n.dart';
import '../discover/shell/discover_controller.dart';
import '../photo/folder_picker.dart';

/// RSS 订阅源管理（下载 App 的第二个二级菜单）。
///
/// 从「发现」搬过来的：RSS 本质是下载来源，和发现（TMDB 榜单/订阅）不是一回事，
/// 放在下载器旁边更顺手。数据仍走 `DiscoverController` 的 feeds/ledger 接口
/// （同一套 `/discover/rss/*` 后端），只是渲染位置换了。
///
/// 发现页那边不再挂 RSS 页签，也不会再列出 RSS 产生的下载任务。
class RssPage extends StatefulWidget {
  const RssPage({super.key});

  @override
  State<RssPage> createState() => _RssPageState();
}

class _RssPageState extends State<RssPage> {
  late final DiscoverController _c = Get.isRegistered<DiscoverController>()
      ? Get.find<DiscoverController>()
      : Get.put(DiscoverController());

  @override
  void initState() {
    super.initState();
    unawaited(_c.loadFeeds());
    unawaited(_c.loadLedger());
    // RSS 源不填目录时用「下载设置」里的默认目录，界面上要把默认值显示出来
    unawaited(_c.loadFilter());
  }

  @override
  Widget build(BuildContext context) {
    return _RssBody(c: _c);
  }
}

class _RssBody extends StatelessWidget {
  const _RssBody({required this.c});

  final DiscoverController c;

  @override
  Widget build(BuildContext context) {
    return ListView(
      padding: const EdgeInsets.all(12),
      children: [
        Row(
          children: [
            Expanded(
              child: Text(
                'discover_rss_feeds'.tr,
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ),
            TextButton.icon(
              onPressed: () async {
                await c.loadFeeds();
                if (context.mounted) {
                  await showDialog<void>(
                    context: context,
                    builder: (_) => _AddFeedDialog(c),
                  );
                }
              },
              icon: const Icon(Icons.add),
              label: Text('discover_add'.tr),
            ),
            TextButton.icon(
              onPressed: () async {
                await c.loadFeeds();
              },
              icon: const Icon(Icons.refresh),
              label: Text('discover_refresh'.tr),
            ),
          ],
        ),
        Obx(
          () => Column(
            children: c.feeds.map((f) {
              final own = (f['save_path'] ?? '').toString();
              final fallback =
                  (c.downloadFilter['movie_save_path'] ?? '').toString();
              final dir = own.isNotEmpty ? own : fallback;
              final auto =
                  f['auto_download'] == 1 || f['auto_download'] == true;
              final immediate =
                  f['immediate'] == 1 || f['immediate'] == true;
              final fid = f['id'] is int ? f['id'] as int : null;
              return Card(
                child: Column(
                  children: [
                    ListTile(
                      title: Text((f['name'] ?? '') as String),
                      subtitle: Column(
                        crossAxisAlignment: CrossAxisAlignment.start,
                        children: [
                          Text(
                            '${f['url_masked'] ?? ''} · ${f['last_fetch_status'] ?? '-'}',
                          ),
                          Text(
                            dir.isEmpty
                                ? 'discover_rss_no_dir'.tr
                                : '${'discover_rss_dir'.tr}：$dir',
                            maxLines: 1,
                            overflow: TextOverflow.ellipsis,
                            style: const TextStyle(fontSize: 11),
                          ),
                        ],
                      ),
                      trailing: Row(
                        mainAxisSize: MainAxisSize.min,
                        children: [
                          IconButton(
                            icon: const Icon(Icons.refresh),
                            tooltip: 'discover_rss_refresh_one'.tr,
                            onPressed: () async {
                              if (fid != null) await c.refreshFeed(fid);
                            },
                          ),
                          IconButton(
                            icon: const Icon(Icons.delete_outline),
                            onPressed: () async {
                              if (fid != null) await c.deleteFeed(fid);
                            },
                          ),
                        ],
                      ),
                    ),
                    // 两个开关都是「改完立刻生效」：立刻开始还会把该源已在下载器里、
                    // 还没下完的种子一起 start / stop。
                    Padding(
                      padding: const EdgeInsets.only(
                        left: 12,
                        right: 8,
                        bottom: 4,
                      ),
                      // 宽屏两个开关并排（不用各占一行），手机放不下时自动换行
                      child: Wrap(
                        spacing: 18,
                        runSpacing: 2,
                        crossAxisAlignment: WrapCrossAlignment.center,
                        children: [
                          _RssSwitchRow(
                            title: 'discover_rss_auto_download'.tr,
                            hint: 'discover_rss_auto_hint'.tr,
                            value: auto,
                            onChanged: fid == null
                                ? null
                                : (v) async {
                                    final n = await c.setFeedSettings(
                                      fid,
                                      autoDownload: v,
                                    );
                                    if (!context.mounted) return;
                                    ScaffoldMessenger.of(context).showSnackBar(
                                      SnackBar(
                                        content: Text(
                                          n > 0
                                              ? 'discover_feed_submitted'
                                                    .tr
                                                    .replaceAll('{n}', '$n')
                                              : 'discover_saved'.tr,
                                        ),
                                      ),
                                    );
                                  },
                          ),
                          _RssSwitchRow(
                            title: 'discover_rss_immediate_short'.tr,
                            hint: 'discover_rss_immediate_short_hint'.tr,
                            value: immediate,
                            onChanged: fid == null
                                ? null
                                : (v) async {
                                    final n = await c.setFeedSettings(
                                      fid,
                                      immediate: v,
                                    );
                                    if (!context.mounted) return;
                                    ScaffoldMessenger.of(context).showSnackBar(
                                      SnackBar(
                                        content: Text(
                                          n > 0
                                              ? 'discover_feed_applied'
                                                    .tr
                                                    .replaceAll('{n}', '$n')
                                              : 'discover_saved'.tr,
                                        ),
                                      ),
                                    );
                                  },
                          ),
                        ],
                      ),
                    ),
                  ],
                ),
              );
            }).toList(),
          ),
        ),
        const SizedBox(height: 16),
        // ===== 下载台账（永久记录：只要下过一次就不再重复下载）=====
        Row(
          children: [
            Expanded(
              child: Text(
                'discover_ledger_title'.tr,
                style: Theme.of(context).textTheme.titleMedium,
              ),
            ),
            TextButton.icon(
              onPressed: () => c.loadLedger(),
              icon: const Icon(Icons.refresh),
              label: Text('discover_refresh'.tr),
            ),
            TextButton.icon(
              onPressed: () async {
                final ok = await showDialog<bool>(
                  context: context,
                  builder: (dctx) => AlertDialog(
                    title: Text('discover_ledger_clear'.tr),
                    content: Text('discover_ledger_clear_confirm'.tr),
                    actions: [
                      TextButton(
                        onPressed: () => Navigator.pop(dctx, false),
                        child: Text('cancel'.tr),
                      ),
                      FilledButton(
                        onPressed: () => Navigator.pop(dctx, true),
                        child: Text('discover_ledger_clear_ok'.tr),
                      ),
                    ],
                  ),
                );
                if (ok == true) await c.clearLedger();
              },
              icon: const Icon(Icons.delete_sweep_outlined),
              label: Text('discover_ledger_clear'.tr),
            ),
          ],
        ),
        const SizedBox(height: 8),
        // 台账分类：全部（默认）+ 每个订阅源；每页 50 条、只查当前页
        Obx(() {
          final cur = c.ledgerFeedId.value;
          return Wrap(
            spacing: 8,
            runSpacing: 4,
            children: [
              ChoiceChip(
                label: Text('all'.tr),
                selected: cur.isEmpty,
                onSelected: (_) => c.setLedgerFeed(''),
              ),
              for (final f in c.feeds)
                ChoiceChip(
                  label: Text((f['name'] ?? '').toString()),
                  selected:
                      cur == (f['_rawId'] ?? f['id'] ?? '').toString(),
                  onSelected: (_) => c.setLedgerFeed(
                    (f['_rawId'] ?? f['id'] ?? '').toString(),
                  ),
                ),
            ],
          );
        }),
        Obx(() {
          if (c.ledger.isEmpty) {
            return Padding(
              padding: const EdgeInsets.symmetric(vertical: 8),
              child: Text(
                'discover_ledger_empty'.tr,
                style: Theme.of(context).textTheme.bodySmall,
              ),
            );
          }
          return Column(
            children: c.ledger.map((l) {
              final id = l['id'];
              final t = (l['create_time'] ?? '').toString().replaceAll(
                'T',
                ' ',
              );
              final hash = (l['info_hash'] ?? '').toString();
              return Card(
                child: ListTile(
                  dense: true,
                  title: Text(
                    (l['title'] ?? '') as String,
                    maxLines: 2,
                    overflow: TextOverflow.ellipsis,
                  ),
                  subtitle: Column(
                    crossAxisAlignment: CrossAxisAlignment.start,
                    children: [
                      Text(
                        '${_fmtSize(l['size_bytes'])} · #${l['download_task_id'] ?? '-'} · ${t.length > 16 ? t.substring(0, 16) : t}',
                        style: const TextStyle(fontSize: 11),
                      ),
                      if (hash.isNotEmpty)
                        Text(
                          hash,
                          maxLines: 1,
                          overflow: TextOverflow.ellipsis,
                          style: const TextStyle(fontSize: 10),
                        ),
                    ],
                  ),
                  trailing: Row(
                    mainAxisSize: MainAxisSize.min,
                    children: [
                      // 重新下载：误删记录 / 删了文件后不用「清空台账」，直接按这条记录再下
                      IconButton(
                        icon: const Icon(Icons.replay),
                        tooltip: 'discover_ledger_redownload'.tr,
                        onPressed: () async {
                          if (id is! int) return;
                          final r = await c.redownloadLedgerItem(id);
                          if (!context.mounted) return;
                          final msg = r.ok
                              ? (r.message == 'duplicate'
                                    ? 'discover_ledger_redownload_dup'.tr
                                    : 'discover_ledger_redownload_ok'.tr)
                              : 'discover_ledger_redownload_fail'.tr.replaceAll(
                                  '{message}',
                                  r.message,
                                );
                          ScaffoldMessenger.of(
                            context,
                          ).showSnackBar(SnackBar(content: Text(msg)));
                        },
                      ),
                      IconButton(
                        icon: const Icon(Icons.delete_outline),
                        tooltip: 'discover_ledger_delete'.tr,
                        onPressed: () async {
                          if (id is int) await c.deleteLedgerItem(id);
                        },
                      ),
                    ],
                  ),
                ),
              );
            }).toList(),
          );
        }),
        // 分页：一页 50 条（只查当前页），少于两页不显示
        Obx(() {
          if (c.ledgerTotal.value <= DiscoverController.ledgerPageSize) {
            return const SizedBox.shrink();
          }
          final pages = c.ledgerPages;
          final page = c.ledgerPage.value;
          return Padding(
            padding: const EdgeInsets.only(top: 6, bottom: 12),
            child: Row(
              mainAxisAlignment: MainAxisAlignment.center,
              children: [
                IconButton(
                  tooltip: 'discover_ledger_prev'.tr,
                  onPressed: page > 1 ? () => c.setLedgerPage(page - 1) : null,
                  icon: const Icon(Icons.chevron_left),
                ),
                Padding(
                  padding: const EdgeInsets.symmetric(horizontal: 4),
                  child: Text(
                    'discover_ledger_page_info'
                        .tr
                        .replaceAll('{page}', '$page')
                        .replaceAll('{pages}', '$pages')
                        .replaceAll('{total}', '${c.ledgerTotal.value}'),
                    style: Theme.of(context).textTheme.bodySmall,
                  ),
                ),
                IconButton(
                  tooltip: 'discover_ledger_next'.tr,
                  onPressed:
                      page < pages ? () => c.setLedgerPage(page + 1) : null,
                  icon: const Icon(Icons.chevron_right),
                ),
              ],
            ),
          );
        }),
      ],
    );
  }
}

/// RSS 源设置的一行：说明 + 开关**紧挨着**（`mainAxisSize.min`，开关不再被
/// 定宽 300 的占位推到远处）。宽屏两个开关并排一行，窄屏由外层 Wrap 自动换行。
class _RssSwitchRow extends StatelessWidget {
  const _RssSwitchRow({
    required this.title,
    required this.hint,
    required this.value,
    required this.onChanged,
  });

  final String title;
  final String hint;
  final bool value;
  final ValueChanged<bool>? onChanged;

  @override
  Widget build(BuildContext context) {
    return Row(
      mainAxisSize: MainAxisSize.min,
      children: [
        ConstrainedBox(
          constraints: const BoxConstraints(maxWidth: 260),
          child: Column(
            crossAxisAlignment: CrossAxisAlignment.start,
            mainAxisSize: MainAxisSize.min,
            children: [
              Text(
                title,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: const TextStyle(fontSize: 13),
              ),
              Text(
                hint,
                maxLines: 1,
                overflow: TextOverflow.ellipsis,
                style: TextStyle(
                  fontSize: 11,
                  color: Theme.of(context).textTheme.bodySmall?.color,
                ),
              ),
            ],
          ),
        ),
        const SizedBox(width: 6),
        Switch(
          value: value,
          onChanged: onChanged,
          materialTapTargetSize: MaterialTapTargetSize.shrinkWrap,
        ),
      ],
    );
  }
}

class _AddFeedDialog extends StatefulWidget {
  const _AddFeedDialog(this.c);

  final DiscoverController c;

  @override
  State<_AddFeedDialog> createState() => _AddFeedDialogState();
}

class _AddFeedDialogState extends State<_AddFeedDialog> {
  final _url = TextEditingController();
  final _name = TextEditingController();

  /// 该源专属下载目录；空 = 用「下载设置」里的默认目录
  String _savePath = '';

  /// 立即下载：关掉时只把种子挂到下载器上，任务保持暂停
  bool _immediate = true;

  @override
  void dispose() {
    _url.dispose();
    _name.dispose();
    super.dispose();
  }

  @override
  Widget build(BuildContext context) {
    // 宽度定死（窗口放不下时收窄），填链接不会把弹窗撑宽 ——
    // 内容变多只往下长，超高就在弹窗里滚。
    final width = (MediaQuery.sizeOf(context).width - 96).clamp(280.0, 700.0);
    return AlertDialog(
      title: Text('discover_rss_add_feed'.tr),
      content: SizedBox(
        width: width,
        child: SingleChildScrollView(
          child: Column(
            mainAxisSize: MainAxisSize.min,
            children: [
              TextField(
                controller: _url,
                decoration: InputDecoration(labelText: 'discover_rss_url'.tr),
              ),
              TextField(
                controller: _name,
                decoration: InputDecoration(labelText: 'discover_site_name'.tr),
              ),
              const SizedBox(height: 10),
              // 下载目录：选而不是填（服务端绝对路径，正好也是 transmission 的 download-dir）
              InputDecorator(
                decoration: InputDecoration(
                  labelText: 'discover_rss_save_path'.tr,
                  helperText:
                      widget.c.downloadFilter['movie_save_path'] == null ||
                              (widget.c.downloadFilter['movie_save_path'] ?? '')
                                  .toString()
                                  .isEmpty
                          ? 'discover_rss_save_path_hint'.tr
                          : '${'discover_rss_default_dir'.tr}：'
                                '${widget.c.downloadFilter['movie_save_path']}',
                  isDense: true,
                ),
                child: Row(
                  children: [
                    Expanded(
                      child: Text(
                        _savePath.isEmpty
                            ? 'discover_rss_default_dir'.tr
                            : _savePath,
                        maxLines: 1,
                        overflow: TextOverflow.ellipsis,
                        style: TextStyle(
                          fontSize: 13,
                          color: _savePath.isEmpty
                              ? Theme.of(context).textTheme.bodySmall?.color
                              : null,
                        ),
                      ),
                    ),
                    TextButton.icon(
                      onPressed: () async {
                        final picked = await showFolderPicker(context);
                        if (picked == null || !context.mounted) return;
                        setState(() => _savePath = picked);
                      },
                      icon: const Icon(Icons.folder_open, size: 16),
                      label: Text('discover_rss_pick_dir'.tr),
                    ),
                  ],
                ),
              ),
              SwitchListTile(
                dense: true,
                contentPadding: EdgeInsets.zero,
                title: Text('discover_rss_immediate'.tr),
                subtitle: Text(
                  'discover_rss_immediate_hint'.tr,
                  style: const TextStyle(fontSize: 11),
                ),
                value: _immediate,
                onChanged: (v) => setState(() => _immediate = v),
              ),
            ],
          ),
        ),
      ),
      actions: [
        TextButton(
          onPressed: () => Navigator.pop(context),
          child: Text('cancel'.tr),
        ),
        FilledButton(
          onPressed: () async {
            final ok = await widget.c.addFeed(
              url: _url.text.trim(),
              name: _name.text.trim(),
              savePath: _savePath,
              immediate: _immediate,
            );
            if (ok && context.mounted) Navigator.pop(context);
          },
          child: Text('discover_save'.tr),
        ),
      ],
    );
  }
}

String _fmtSize(dynamic bytes) {
  final n = bytes is num ? bytes.toDouble() : double.tryParse('$bytes') ?? 0;
  if (n <= 0) return '-';
  const gb = 1024 * 1024 * 1024;
  const mb = 1024 * 1024;
  if (n >= gb) return '${(n / gb).toStringAsFixed(2)} GB';
  return '${(n / mb).toStringAsFixed(1)} MB';
}
