#include "flutter_window.h"

#include <commctrl.h>

#include <optional>

#pragma comment(lib, "comctl32.lib")

#include "flutter/generated_plugin_registrant.h"
#include "utils.h"

namespace {

// Flutter 3.47.8 Windows 引擎的辅助功能实现有一个原生崩溃（HitTestSync
// 递归时直接解引用已经失效的子节点 delegate，flutter_windows.dll+0xfa13）。
// 只要有 UIA/MSAA 客户端（uTools、输入法、自动化工具等）查询本窗口，引擎
// 就会在 WM_GETOBJECT 里启用语义树；地图缩放时大量节点进出视野，就可能踩中。
// 本应用不依赖读屏软件，这里直接屏蔽窗口的 WM_GETOBJECT，让引擎不创建
// 无障碍桥，从根上避免该崩溃。
LRESULT CALLBACK BlockAccessibilitySubclass(HWND hwnd, UINT message,
                                            WPARAM wparam, LPARAM lparam,
                                            UINT_PTR subclass_id,
                                            DWORD_PTR ref_data) {
  if (message == WM_GETOBJECT) {
    return 0;
  }
  (void)subclass_id;
  (void)ref_data;
  return DefSubclassProc(hwnd, message, wparam, lparam);
}

}  // namespace

FlutterWindow::FlutterWindow(const flutter::DartProject& project)
    : project_(project) {}

FlutterWindow::~FlutterWindow() {}

bool FlutterWindow::OnCreate() {
  if (!Win32Window::OnCreate()) {
    return false;
  }

  RECT frame = GetClientArea();

  // The size here must match the window dimensions to avoid unnecessary surface
  // creation / destruction in the startup path.
  flutter_controller_ = std::make_unique<flutter::FlutterViewController>(
      frame.right - frame.left, frame.bottom - frame.top, project_);
  // Ensure that basic setup of the controller was successful.
  if (!flutter_controller_->engine() || !flutter_controller_->view()) {
    return false;
  }
  RegisterPlugins(flutter_controller_->engine());
  HWND flutter_view_hwnd = flutter_controller_->view()->GetNativeWindow();
  SetChildContent(flutter_view_hwnd);
  SetWindowSubclass(flutter_view_hwnd, BlockAccessibilitySubclass, 1, 0);

  // 静默启动（设置 → 启动时最小化到托盘）：这里**不挂**首帧 Show 回调，
  // 窗口就一直是创建时的隐藏态 —— 托盘图标由 Dart 侧的 tray_manager 负责，
  // 点一下就 windowManager.show()。等 Dart 起来再 hide 会闪一个空窗口。
  if (StartHiddenRequested()) {
    return true;
  }

  flutter_controller_->engine()->SetNextFrameCallback([&]() {
    this->Show();
  });

  // Flutter can complete the first frame before the "show window" callback is
  // registered. The following call ensures a frame is pending to ensure the
  // window is shown. It is a no-op if the first frame hasn't completed yet.
  flutter_controller_->ForceRedraw();

  return true;
}

void FlutterWindow::OnDestroy() {
  if (flutter_controller_) {
    flutter_controller_ = nullptr;
  }

  Win32Window::OnDestroy();
}

LRESULT
FlutterWindow::MessageHandler(HWND hwnd, UINT const message,
                              WPARAM const wparam,
                              LPARAM const lparam) noexcept {
  // 顶层窗口同样不暴露自定义无障碍对象，避免 UIA/MSAA 客户端触发引擎
  // 语义树更新（见文件顶部说明）。
  if (message == WM_GETOBJECT) {
    return 0;
  }

  // Give Flutter, including plugins, an opportunity to handle window messages.
  if (flutter_controller_) {
    std::optional<LRESULT> result =
        flutter_controller_->HandleTopLevelWindowProc(hwnd, message, wparam,
                                                      lparam);
    if (result) {
      return *result;
    }
  }

  switch (message) {
    case WM_FONTCHANGE:
      flutter_controller_->engine()->ReloadSystemFonts();
      break;
  }

  return Win32Window::MessageHandler(hwnd, message, wparam, lparam);
}
