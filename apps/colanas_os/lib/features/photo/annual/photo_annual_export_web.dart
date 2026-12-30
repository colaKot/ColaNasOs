// 只在 Web 条件导入分支（dart.library.js_interop：dart2js 与 dart2wasm 都成立）里编译。
import 'dart:async';
import 'dart:js_interop';
import 'dart:typed_data';

import 'package:web/web.dart' as web;

/// Web 端：把 PNG 字节包成 blob，用临时 <a download> 触发下载。
///
/// 使用 package:web + dart:js_interop（不再用 dart:html），dart2js 与 dart2wasm 都能编译。
Future<String?> saveAnnualReportPng(Uint8List bytes, String suggestedName) async {
  final blobPart = Uint8List.fromList(bytes).buffer.toJS;
  final blob = web.Blob([blobPart].toJS, web.BlobPropertyBag(type: 'image/png'));
  final url = web.URL.createObjectURL(blob);
  final anchor = web.HTMLAnchorElement()
    ..href = url
    ..download = suggestedName;
  web.document.body?.append(anchor);
  anchor.click();
  anchor.remove();
  // 部分浏览器（尤其 Safari）在 click 返回后需要一点时间才真正开始下载，延迟释放更稳。
  unawaited(Future<void>.delayed(const Duration(seconds: 1), () => web.URL.revokeObjectURL(url)));
  return suggestedName;
}