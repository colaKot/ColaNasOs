import 'package:material_ui/material_ui.dart';
import 'package:nas_ui/nas_ui.dart';

import 'photo_face_relations_section.dart';

/// 人物关系独立页 —— 只作「直达 / 旧入口」兜底。
///
/// 2026-12-09 起「人物关系」模块搬到了「人物」页人脸墙正下方
/// （`PhotoSmartPage` 的 faces 分支），菜单里不再出现这个入口；
/// 页面本身保留，避免历史书签 / 脚本直接打开时落到空白页。
class PhotoFaceRelationsPage extends StatelessWidget {
  const PhotoFaceRelationsPage({super.key, this.embedded = true});

  final bool embedded;

  @override
  Widget build(BuildContext context) {
    return Scaffold(
      appBar: embedded ? null : AppBar(title: Text(tr('photo.relations.title'))),
      body: const SingleChildScrollView(
        child: PhotoFaceRelationsSection(),
      ),
    );
  }
}
