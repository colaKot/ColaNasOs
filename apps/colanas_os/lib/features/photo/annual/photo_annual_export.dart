/// 年度报告长图的落盘能力：桌面 / 移动端弹保存框，Web 触发下载。
///
/// 单独条件导入的原因和 `photo_download_*` 一样：`dart:io` 与 Web 实现
/// 不能同时出现在一个能编译到所有平台的库里。
///
/// Web 分支用 `dart.library.js_interop` 守卫（dart2js 与 dart2wasm 均为真）：
/// 若沿用旧的 HTML 库守卫，dart2wasm 下会判假而落到 stub，导致 wasm 构建的
/// 年度报告导出静默失效。
library;

export 'photo_annual_export_stub.dart'
    if (dart.library.io) 'photo_annual_export_io.dart'
    if (dart.library.js_interop) 'photo_annual_export_web.dart';