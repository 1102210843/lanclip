# Android 客户端

Android 客户端复用现有 Tauri 2 外壳、Rust runtime 与 Web UI，使用与桌面版相同的 Noise 配对、会话和文件协议。它不会因为多了一个移动端而改变现有设备的协议版本。

## 当前范围

- 最低 Android 8.0（API 26）；当前构建目标为 targetSdk 36，首个发布 ABI 为 `arm64-v8a`。
- 可配对、查看设备、暂停同步、逐设备停用、解除配对；可收发文本，剪贴板列表、传输进度、网络自检和语言设置沿用桌面版。
- 能通过 Android 系统分享面板把**纯文本**分享到 LanClip；文本会写入系统剪贴板，再走现有同步流程。
- 系统文件选择器可以为某一台在线设备选择**多个文件**发送；文件先复制到应用 cache/staging，再走现有文件传输协议。系统文件管理器的“分享文件到 LanClip”、文件夹选择以及 Android 端的外部文件剪贴板读取尚未完成。
- 接收文件仍写入应用私有的 `Inbox`；Android 端通过 FileProvider 把单个文件写入系统剪贴板；目录不会作为可粘贴 URI 写入剪贴板。
- 桌面版的自定义收件箱路径、登录时自动启动、打开收件箱、系统托盘与菜单栏进度不适用于 Android，已从移动端界面隐藏。

## 权限

- `INTERNET`、`ACCESS_NETWORK_STATE`、`ACCESS_WIFI_STATE`：TCP、局域网发现与状态检查。
- `CHANGE_NETWORK_STATE`、`CHANGE_WIFI_STATE`、`CHANGE_WIFI_MULTICAST_STATE`：`connectedDevice` 前台服务前提，以及 mDNS 的 `MulticastLock`。
- `POST_NOTIFICATIONS`：Android 13+ 的常驻通知；拒绝时前台服务仍可运行，但通知不会出现在通知栏。
- `ACCESS_LOCAL_NETWORK`：Android 16+ 的本地网络保护运行时权限。Tauri 的 debug manifest 会声明它，本应用也显式声明并在 Android 16+ 首次启动时请求；拒绝后需到系统设置开启。
- `FOREGROUND_SERVICE`、`FOREGROUND_SERVICE_CONNECTED_DEVICE`：同进程前台服务 `SyncService`，类型为 `connectedDevice`，在 Activity 前台启动。
- 不申请存储、位置或无障碍权限。文件选择走 SAF 授权。

## 后台与剪贴板限制

- Android 10+ 只允许当前有输入焦点的应用读取剪贴板，因此 Android 端**只在 Activity 拥有 window focus 时**读取剪贴板；失焦即停，恢复焦点后只发送内容发生变化的新内容。不会用 AccessibilityService 或输入法绕过。
- `SyncService` 使进程在后台继续接收网络消息；收到文本时尝试写入系统剪贴板，失败时不影响网络协议。Android 13+ 约 1 小时后自动清理剪贴板是系统行为。
- 不使用开机广播自启；系统回收进程后，下一次打开 LanClip 才会恢复运行时。厂商省电策略或 Android 12+ 的后台启动限制可能影响服务。

## 本机构建

前置：Rust stable、Node.js 20+、pnpm、JDK 17 或 21、Android SDK 与 NDK。当前 Android Gradle 模板使用 AGP 9.x，需要与模板匹配的 NDK。

```bash
rustup target add aarch64-linux-android
export ANDROID_HOME="$HOME/Library/Android/sdk"
sdkmanager "ndk;27.3.13750724" "platforms;android-36" "build-tools;36.0.0"
export NDK_HOME="$ANDROID_HOME/ndk/27.3.13750724"
cd ui && pnpm install && pnpm build
cd ../src-tauri
../ui/node_modules/.bin/tauri android build --debug --apk --target aarch64
```

生成的 APK 位于 `src-tauri/gen/android/app/build/outputs/apk/` 下。`src-tauri/gen/android/` 是提交在仓库里的 Gradle 工程；如果 Tauri 升级后需要重新生成，先备份 Kotlin bridge（`AndroidBridge.kt`、`SyncService.kt`、`MainActivity.kt`）、Manifest、权限、FileProvider 配置和中文通知资源。

GitHub Actions 的 `build-installers.yml` 有一个 `android-arm64` job，产出 debug 签名的 `lanclip-android-arm64-debug` artifact。该包用于真机验收，不是正式签名分发包；正式签名需要后续由仓库 Secrets 提供 keystore。

## 数据与安全

- 配置和收件箱位于应用私有目录 `dataDir/files`（与 FileProvider 的 `files-path` 对应），通过 Tauri 的 app data path 注入；Android 不读取 `HOME`。
- 身份和每台设备的 PSK 通过 Android Keystore AES-GCM 加密后存于应用私有 SharedPreferences，没有明文回退。
- 文件 URI 仅由 `FileProvider` 暴露 `Inbox` 与 `lanclip-staging`（cache）中的文件；不暴露外部存储根目录。
- Android 的 `ClipboardBackend` 使用内容哈希作为序列号（Android 没有桌面 OS 那样的剪贴板 change count），并沿用 own-write 指纹避免重复发送。

## 验收要点

- 空状态、配对、在线/离线、文本双向、重复内容不重发、暂停继续、设备停用/解除、剪贴板历史复制、删除/清理和网络自检。
- 前后台切换：失焦/后台不读取剪贴板；回到前台后只发送已经变化的内容；屏幕关闭后前台服务通知仍在。
- 通知权限拒绝、Wi-Fi 切换、VPN、断线重连、Android 厂商省电模式；无网络时给出明确提示。
- 文本分享到 LanClip；SAF 选文件后传输完成并清理 staging（缓存由系统回收）；接收文件能写入剪贴板。
- 旋转、深色模式、中英文、安全区、底部标签和 44dp 触控目标。

本清单中的真机项仍需在 Android 设备上执行；Rust 交叉编译与 Gradle 编译不能替代真机验证。