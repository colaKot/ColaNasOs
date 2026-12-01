#include <flutter/dart_project.h>
#include <flutter/flutter_view_controller.h>
#include <windows.h>

#include "flutter_window.h"
#include "utils.h"

namespace {

// 单实例判据用命名互斥量：句柄归内核对象管理，进程正常退出/被强杀都会自动释放，
// 不会出现「进程已经死了，锁还留着，再也打不开」的情况。
//
// 名字带 exe 文件名：完整端 / 相册端 / 音乐端 / 同步端是四个 exe，
// 名字写死会让它们互相挤（开了音乐端就点不开相册端），而它们本来就该各开一个。
constexpr const wchar_t kInstanceMutexPrefix[] = L"Local\\ColaNasOsClient.SingleInstance.";
// Flutter Windows 嵌入层注册的窗口类（见 win32_window.cpp），第二个实例据此找主窗口。
constexpr const wchar_t kMainWindowClass[] = L"FLUTTER_RUNNER_WIN32_WINDOW";

/// 本进程 exe 的完整路径（小写比较用）
std::wstring SelfImagePath() {
  wchar_t path[MAX_PATH * 2];
  const DWORD len =
      ::GetModuleFileNameW(nullptr, path, static_cast<DWORD>(sizeof(path) / sizeof(path[0])));
  return std::wstring(path, len);
}

/// 目标进程是不是同一个 exe（同一台机器上可能同时跑着别的 ColaNasOs 客户端）
bool IsSameExecutable(DWORD pid) {
  HANDLE process = ::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
  if (process == nullptr) return false;
  wchar_t path[MAX_PATH * 2];
  DWORD size = static_cast<DWORD>(sizeof(path) / sizeof(path[0]));
  const bool ok = ::QueryFullProcessImageNameW(process, 0, path, &size) != FALSE;
  ::CloseHandle(process);
  if (!ok) return false;
  return ::lstrcmpiW(std::wstring(path, size).c_str(), SelfImagePath().c_str()) == 0;
}

struct FindContext {
  HWND window;
};

BOOL CALLBACK FindMainWindowProc(HWND hwnd, LPARAM param) {
  wchar_t cls[256];
  if (::GetClassNameW(hwnd, cls, static_cast<int>(sizeof(cls) / sizeof(cls[0]))) == 0) {
    return TRUE;
  }
  if (::lstrcmpW(cls, kMainWindowClass) != 0) return TRUE;

  DWORD pid = 0;
  ::GetWindowThreadProcessId(hwnd, &pid);
  if (pid == 0 || pid == ::GetCurrentProcessId()) return TRUE;
  if (!IsSameExecutable(pid)) return TRUE;

  reinterpret_cast<FindContext*>(param)->window = hwnd;
  return FALSE;  // 找到就停
}

/// 找已在运行的同一个 exe 的主窗口。
///
/// ⚠️ 原来用 `FindWindowW(类名, nullptr)`：实测在这台机器上**返回 0**（窗口明明在，
/// 类名也一模一样），于是「再点一次快捷方式」没有任何反应。改成 EnumWindows 逐个比对
/// 类名 + 进程 exe 路径，稳。
HWND FindRunningInstance() {
  FindContext ctx{nullptr};
  // 第一次启动可能还在建窗口：短暂重试，避免「第二次启动毫无反应」。
  for (int i = 0; i < 20 && ctx.window == nullptr; ++i) {
    ::EnumWindows(FindMainWindowProc, reinterpret_cast<LPARAM>(&ctx));
    if (ctx.window == nullptr) ::Sleep(100);
  }
  return ctx.window;
}

/// 把已在运行的窗口唤到前台：隐藏态先显示 → 还原最小化 → 置前 → 任务栏闪烁兜底。
///
/// Windows 会拒绝后台进程直接抢焦点，所以先临时 AttachThreadInput 到目标窗口线程，
/// 置前后再解除；即使系统仍不给焦点，FlashWindowEx 也会让任务栏图标闪烁提示用户。
void ActivateWindow(HWND window) {
  if (window == nullptr) return;

  // 静默启动（启动时最小化到托盘）的窗口是**从未 Show 过**的隐藏态：
  // 只 SW_RESTORE 不会让它出现，必须先 SW_SHOW，否则用户再点一次快捷方式会觉得「没反应」。
  if (!::IsWindowVisible(window)) ::ShowWindow(window, SW_SHOW);
  if (::IsIconic(window)) ::ShowWindow(window, SW_RESTORE);

  const DWORD target_thread = ::GetWindowThreadProcessId(window, nullptr);
  const DWORD self_thread = ::GetCurrentThreadId();
  const bool attached = target_thread != 0 && target_thread != self_thread &&
                        ::AttachThreadInput(self_thread, target_thread, TRUE);
  ::SetForegroundWindow(window);
  ::BringWindowToTop(window);
  if (attached) ::AttachThreadInput(self_thread, target_thread, FALSE);

  FLASHWINFO flash{sizeof(flash), window, FLASHW_ALL | FLASHW_TIMERNOFG, 0, 0};
  ::FlashWindowEx(&flash);
}

/// 已有实例的存活状态。
enum class InstanceProbe {
  kNone,   // 互斥量在，但找不到本 exe 的主窗口（可能正在启动 / 另一份安装）
  kAlive,  // 窗口在，且消息循环有响应
  kHung,   // 窗口在，但 600 ms 内连 WM_NULL 都不回 —— 界面已经卡死
};

/// 探测已有实例：**找窗口 + 发 WM_NULL 看它回不回**。
///
/// 为什么必须探测（2026-11-30 事故）：客户端主线程卡死后，窗口还在、只是不响应；
/// 原来的逻辑只把窗口置前就 `return EXIT_SUCCESS`，用户看到的是「双击毫无反应」，
/// 只能去任务管理器手动结束进程。
///
/// ⚠️ 判「卡死」要重试：一次 600 ms 超时就把健康实例杀掉是不可接受的
/// （比如它正在一次性解码几十张缩略图，正好堵了一秒）。这里最多探 3 次、
/// 每次 1.2 s、间隔 300 ms：真的卡死会一直不回；只是忙的实例通常在下一轮就回来了。
InstanceProbe ProbeRunningInstance(HWND* out_window) {
  HWND window = FindRunningInstance();
  if (out_window != nullptr) *out_window = window;
  if (window == nullptr) return InstanceProbe::kNone;

  for (int attempt = 0; attempt < 3; ++attempt) {
    if (attempt > 0) ::Sleep(300);
    DWORD_PTR ping = 0;
    // SMTO_ABORTIFHUNG：目标线程已被系统标记为「无响应」时立刻返回，不必干等。
    // SMTO_BLOCK：本进程还在启动早期、没有消息循环，阻塞调用是安全的。
    const LRESULT replied = ::SendMessageTimeoutW(
        window, WM_NULL, 0, 0, SMTO_ABORTIFHUNG | SMTO_BLOCK, 1200, &ping);
    if (replied != 0) return InstanceProbe::kAlive;
    // 窗口可能在探测期间被关掉了：按「找不到」处理，别再往下杀
    if (!::IsWindow(window)) return InstanceProbe::kNone;
  }
  return InstanceProbe::kHung;
}

/// 结束卡死的旧实例。返回 true 表示进程确实被结束了。
bool TerminateHungInstance(HWND window) {
  DWORD pid = 0;
  ::GetWindowThreadProcessId(window, &pid);
  if (pid == 0) return false;
  HANDLE process = ::OpenProcess(PROCESS_TERMINATE | SYNCHRONIZE, FALSE, pid);
  if (process == nullptr) return false;
  const bool killed = ::TerminateProcess(process, 1) != FALSE;
  if (killed) ::WaitForSingleObject(process, 5000);
  ::CloseHandle(process);
  return killed;
}

}  // namespace

int APIENTRY wWinMain(_In_ HINSTANCE instance, _In_opt_ HINSTANCE prev,
                      _In_ wchar_t *command_line, _In_ int show_command) {
  // Attach to console when present (e.g., 'flutter run') or create a
  // new console when running with a debugger.
  if (!::AttachConsole(ATTACH_PARENT_PROCESS) && ::IsDebuggerPresent()) {
    CreateAndAttachConsole();
  }

  // Initialize COM, so that it is available for use in the library and/or
  // plugins.
  ::CoInitializeEx(nullptr, COINIT_APARTMENTTHREADED);

  // 同一台机器只允许**同一个 exe** 开一个窗口：双击快捷方式、开始菜单、命令行最终
  // 都是这个进程，所以在这里统一拦截，第二个实例不开窗口，只把已有窗口唤到前台。
  // 互斥量创建失败时按单实例放行 —— 不能因为拿不到锁就让用户打不开软件。
  const std::wstring image = SelfImagePath();
  const size_t slash = image.find_last_of(L"\\/");
  const std::wstring mutex_name = std::wstring(kInstanceMutexPrefix) +
                                  (slash == std::wstring::npos ? image : image.substr(slash + 1));
  HANDLE instance_mutex = ::CreateMutexW(nullptr, TRUE, mutex_name.c_str());
  if (instance_mutex != nullptr && ::GetLastError() == ERROR_ALREADY_EXISTS) {
    HWND running = nullptr;
    const InstanceProbe probe = ProbeRunningInstance(&running);

    if (probe == InstanceProbe::kAlive) {
      // 正常情况：已有窗口有响应，置前就好
      ActivateWindow(running);
      ::CloseHandle(instance_mutex);
      return EXIT_SUCCESS;
    }

    // 走到这里说明「互斥量被占着，但那个实例要么卡死、要么窗口找不到」。
    // 以前一律静默 return —— 用户双击后什么都没有，只能去任务管理器杀进程。
    // 双击的意图就是「我要用」，所以：
    //   1) 窗口不响应 → 结束旧进程，继续启动新的；
    //   2) 压根没找到窗口 → 再等 3 秒（可能它正在建窗口），然后照常启动。
    // 极端情况下会短暂出现两个实例，但那也比「点不开软件」好 —— 用户看得见，
    // 关掉一个就行。
    if (probe == InstanceProbe::kHung && running != nullptr) {
      TerminateHungInstance(running);
    } else if (probe == InstanceProbe::kNone) {
      for (int i = 0; i < 30 && running == nullptr; ++i) {
        ::Sleep(100);
        running = FindRunningInstance();
      }
      if (running != nullptr) {
        // 等到了：这次要按它的状态决定（可能是刚启动完的正常实例）
        if (ProbeRunningInstance(&running) == InstanceProbe::kAlive) {
          ActivateWindow(running);
          ::CloseHandle(instance_mutex);
          return EXIT_SUCCESS;
        }
        TerminateHungInstance(running);
      }
    }

    // 旧实例已被结束（或根本没找到）：把互斥量让出来，再重新占一个，
    // 免得后面再有第二个进程启动时把我们当成「已有实例」。
    ::CloseHandle(instance_mutex);
    instance_mutex = nullptr;
    for (int i = 0; i < 20 && instance_mutex == nullptr; ++i) {
      HANDLE retry = ::CreateMutexW(nullptr, TRUE, mutex_name.c_str());
      if (retry == nullptr) break;
      if (::GetLastError() != ERROR_ALREADY_EXISTS) {
        instance_mutex = retry;
        break;
      }
      // 旧进程刚被 Terminate，内核对象回收可能还差几毫秒
      ::CloseHandle(retry);
      ::Sleep(50);
    }
    // 拿不到就算了：不能因为锁的问题把用户挡在门外，继续开窗口。
  }

  flutter::DartProject project(L"data");

  std::vector<std::string> command_line_arguments =
      GetCommandLineArguments();

  project.set_dart_entrypoint_arguments(std::move(command_line_arguments));

  FlutterWindow window(project);
  Win32Window::Point origin(10, 10);
  Win32Window::Size size(1280, 720);
  if (!window.Create(L"ColaNasOs 客户端", origin, size)) {
    return EXIT_FAILURE;
  }
  window.SetQuitOnClose(true);

  ::MSG msg;
  while (::GetMessage(&msg, nullptr, 0, 0)) {
    ::TranslateMessage(&msg);
    ::DispatchMessage(&msg);
  }

  ::CoUninitialize();
  return EXIT_SUCCESS;
}
