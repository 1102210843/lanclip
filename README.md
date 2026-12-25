# LanClip

[English](README.en.md) | 简体中文

在 Mac、Windows 和 Android 之间，通过同一个局域网直接共享剪贴板：**纯文本、文件和文件夹**。不需要账号、云服务或互联网。一台设备可以分别与公司电脑、家里电脑建立独立信任，系统托盘会显示文件传输进度。

LanClip 是一个原生桌面应用：Rust 负责剪贴板、加密、网络和文件流，Tauri 提供菜单栏 / 系统托盘和设置窗口。完整剪贴板正文和文件数据不会进入 WebView；剪贴板列表只通过状态接收短预览，完整文本留在运行时用于再次复制。

## 能力

- 双向同步纯文本（最多 256 KiB），保留 Unicode、换行和空格；从 Finder / 资源管理器复制的文件和文件夹会流式发送到对方。
- 支持多台已配对设备。本机复制会发往**所有在线且启用的已配对设备**；收到别处传来的内容只在本机生效，不会转发给其他设备。可以逐设备停用同步。
- 每对设备只保留一条信任关系和加密会话；`添加设备`可以继续添加其他设备，所有配对使用独立密钥。
- 配对使用一次性 8 位码（两分钟有效，五次失败后失效）、SPAKE2 和加密确认；长期会话使用绑定双方身份和配对密钥的 Noise `XXpsk3`。
- 只有双方在线时的新复制会同步。断线、重启、休眠恢复不补发旧内容；主窗口或托盘可以把当前剪贴板主动发给某一台在线设备。
- 收到的文件落在 `~/LanClip/Inbox`（可更改）的独立批次目录，校验完成前不会改剪贴板；失败、取消或上次异常退出遗留的半成品会被清理。
- 收件箱位置可在设置中自定义：点“选择…”用系统文件夹选择器指定，或输入绝对路径后“应用”。为避免扫描或误删无关文件，只能选空文件夹或已经由 LanClip 管理的收件箱；有文件正在接收时不能更改。旧位置的文件不会自动迁移或删除，新位置使用自己的批次记录。
- 收件箱会自动清理：已接收批次默认保留 **7 天**，可改为 1 / 3 / 7 / 14 / 30 天或关闭按天清理（仅按配额）。用量达到配额 **90%** 时自动删除最旧且未受保护的批次，降到约 **80%**；配额本身是接收新文件的硬上限。当前剪贴板引用的批次和正在发送的源文件不会被自动清理；手动清理或更改收件箱后旧剪贴板引用可能失效。
- 关闭窗口只会隐藏到托盘；再次点击菜单栏 / 托盘图标菜单里的“打开 LanClip”、点击 macOS Dock 图标，或重新启动应用，都会恢复主窗口。
- 剪贴板页列出**本次运行**中本机复制或远端收到的文本 / 文件，最多 50 条（总文本预算 512 KiB），重复内容合并并移到顶部，敏感 / 临时剪贴板不记录。退出应用后列表清空；点“复制”会把该条写回系统剪贴板，并作为一次新的本地复制同步给在线设备；如果内容与本机当前剪贴板完全相同，只更新列表顺序 / 时间，不重复发送，也不取消正在进行的传输。
- 界面支持**简体中文 / English**。在“设置 → 偏好设置 → 界面语言”切换后立即生效并写入配置；主窗口、活动 / 自检文案、配对弹窗和系统托盘菜单都会切换。旧配置文件没有语言字段时默认中文。
- 主窗口使用 **设备 / 剪贴板 / 传输 / 设置** 四个标签页：设备页只放本机、已配对设备和网络自检，宽屏下已配对设备与网络自检并排，本机状态只显示一次；剪贴板页查看本次运行最近条目；传输页放实时进度与收件箱；设置页收起低频选项。顶部状态条和标签栏滚动时保持可用，可用左右方向键切换标签。
- 文件传输通过**环形进度菜单栏 / 托盘图标**、鼠标提示、托盘菜单和主窗口同时展示。macOS 菜单栏还显示百分比和方向；Windows 系统托盘图标不常驻数字，打开提示或菜单可看精确百分比。
- 悬停 / 菜单进度按接收端确认写入并校验的字节计算；全部提交后才会向剪贴板写入文件。
- **Android 客户端**：可与已有 Mac / Windows 配对、查看设备、在新复制内容处于 LanClip 前台且有输入焦点时同步文本；支持系统分享文本到 LanClip、通过系统文件选择器发送文件、接收文件后写入剪贴板。Android 10+ 限制后台读剪贴板，不绕过系统限制；Android 端隐藏桌面版的自定义收件箱、托盘和登录启动项。详见 [docs/ANDROID.md](docs/ANDROID.md)。
- 启动后自动做网络环境自检并显示在窗口顶部：本机局域网接口、TCP 端口监听、mDNS / UDP 广播自动发现、系统权限 / Windows 防火墙。macOS 通过 `Network.framework` 的 `NWBrowser` 主动触发本地网络权限弹窗（并读取已授权 / 待授权 / 未授权或不可用状态）；Windows 监听会触发防火墙授权并检查“专用/公用”网络配置文件。曾拒绝的权限只能点“打开网络设置”手动恢复，网络变化或改完权限后可点“重新检查”。

## 首版不包含

- 应用内复制的图片位图、富文本样式、音频 / 视频格式；但作为文件复制的图片、压缩包、可执行文件等可以共享。剪贴板同时有文件和其他内容时按文件处理，不另发附带的路径文本。
- 不支持断点续传、离线队列、共享群组 / 中继、账号、云同步、自动更新和跨重启的持久剪贴板历史；剪贴板列表只在本次运行内存中保留。
- 文件传输失败即整体丢弃：清理临时批次、不续传、不自动重传，也不保留断线待发内容。连接恢复只用于之后的新事件；用户主动重新复制或手动发送会作为全新传输。Windows 剪贴板被占用时仅重试本机写入，不是网络重传。
- 不传符号链接、ACL、扩展属性、Windows 备用数据流。目录和文件内容、名称、空目录及修改时间会保留；跨系统不能表达的名称会安全改名。
- 自动签名和公证尚未纳入流程。当前本地与 GitHub 构建均未配置 Apple Developer ID / Windows 代码签名证书；系统可能显示“未验证的开发者”提示。GitHub 候选 Release 由标签或手动触发构建。
- Android 首版暂未接入系统分享文件到 LanClip、文件夹选择、外部文件剪贴板读取和正式 keystore 签名，也不做 Play 上架；目前只提供明确标注的 debug 签名 APK。

## 从源码运行

前置：Rust（stable）、Node.js 20+ 和 pnpm，macOS 需要 Xcode Command Line Tools；Windows 需要 Visual Studio Build Tools 的“使用 C++ 的桌面开发”、WebView2 和 Rust MSVC 工具链。

```bash
git clone https://github.com/1102210843/lanclip.git
cd lanclip/ui
pnpm install
pnpm build
cd ../src-tauri
../ui/node_modules/.bin/tauri build --debug --bundles app   # macOS 本地 .app 冒烟产物
# 从项目根目录分别在 macOS / Windows 上执行正式打包：
#   cd src-tauri && ../ui/node_modules/.bin/tauri build
```

开发时先在一个终端运行 `cd ui && pnpm dev`，另一个终端运行 `cd src-tauri && cargo run`（debug 构建使用 `http://127.0.0.1:5173`）。也可以从 `src-tauri` 运行 `../ui/node_modules/.bin/tauri dev`。

Android 需要 Android SDK、NDK、JDK 17/21 和 Rust Android targets；安装、本地构建命令和真机限制见 [docs/ANDROID.md](docs/ANDROID.md)。

本仓库不提交构建产物，不包含签名密钥；普通提交不会发布安装包，只有手动触发构建或推送 `v*` 标签才构建候选 Release。


### GitHub Actions 安装包

`.github/workflows/build-installers.yml` 在两种情况下运行：

- 在 GitHub 的 **Actions → build-installers → Run workflow** 手动触发。解压对应 run 的 artifacts 即可下载安装包。
- 推送 `v*` 标签（例如 `git tag v0.1.1 && git push origin v0.1.1`）。除 artifacts 外，还会创建 GitHub Release 并附带 `SHA256SUMS.txt`。

构建矩阵：

- `macos-arm64`：Apple Silicon DMG（`macos-15`）
- `macos-x64`：Intel Mac DMG（`macos-15-intel`）
- `windows-x64`：Windows NSIS `setup.exe` 和 MSI 安装包（`windows-latest`）
- `android-arm64`：Android arm64 debug 签名 APK（`ubuntu-latest`），artifact 名为 `lanclip-android-arm64-debug`

`ci.yml` 仍负责普通 push / PR 的格式、Lint、测试和 UI 检查。安装包工作流不会上传到普通 main push。

当前 GitHub 构建没有配置 Apple Developer ID / Windows 代码签名证书，因此产物是**未签名、未公证**的候选包，macOS Gatekeeper 和 Windows SmartScreen 可能显示未知开发者提示。需要在仓库 Secrets 中接入证书后再补签名与公证步骤。

### macOS 签名与钥匙串提示

LanClip 把设备身份和每个已配对设备的密钥分别存入登录钥匙串。macOS 的钥匙串访问控制绑定应用的代码签名，因此：

- 第一次读取一个条目会要求钥匙串密码；选“允许”只授权本次，选“始终允许”才会记住这次应用签名。身份和每台配对设备的密钥是不同条目，首次可能连续出现几次。
- 用 **ad-hoc 签名** 构建时，签名标识就是二进制哈希；每次重新构建都会变化。系统会把新构建当成另一个应用，所以即使上次点了“始终允许”也会再次询问。
- 使用同一张代码签名证书的构建具有稳定的 designated requirement。本次及之后的安装版已改用本机已有的 `Mac Developer: Yu Sun (NX647356KW)` 身份签名；更新后首次读取旧条目可能还需点一次“始终允许”，之后正常启动不会因签名变化反复询问。
- 后续在本机重新打包后需要再次用同一身份签名，否则会重新出现提示：

```bash
codesign --force --deep --sign "Mac Developer: Yu Sun (NX647356KW)" target/release/bundle/macos/LanClip.app
```

如果同一签名、且已点过“始终允许”仍每次提示，则是登录钥匙串本身未解锁或密码已变更；需要在“钥匙串访问”里解锁/修复登录钥匙串，而不是应用签名问题。

## 使用

1. 两台设备安装并启动 LanClip。首次运行时确认系统允许 LanClip 访问本地网络；Windows 防火墙提示时允许**专用网络**。
2. 在设备 A 点击“添加设备”→“在这台设备上显示配对码”。在设备 B 点击“添加设备”，从“附近的 LanClip 设备”选择 A，或填写 A 界面显示的 `IP:端口`，输入配对码。A 看到对方名称和身份指纹后点击“允许配对”。
3. 配对后稍等片刻，两台设备都显示“在线”。此后在一台设备复制文本或文件即可。
4. 要连接第二台设备，重复添加流程；旧配对不会被覆盖。可在每台设备上暂停自动同步、逐设备停用、解除配对。

### 排障

- **一直离线**：先看设备页的“启动自检”。确认两台设备在同一网段、没有开启客户端隔离 / 访客网络隔离；检查双方防火墙是否允许 LanClip。自动发现同时使用 mDNS（UDP 5353）和局域网 UDP 广播（固定端口 45874）作为备用；mDNS 被路由器或防火墙过滤时，广播仍可在同一网段内发现对方。VPN、虚拟网卡可能使 mDNS 优先通告错误地址；重新打开窗口或手动添加对方地址。
- **mDNS 与广播都不可用**：在“添加设备”中手动输入任意一台设备“本机地址”里的 `IP:端口`，再输入配对码。默认端口为 45873；被占用时使用配对页显示的端口。Windows 防火墙需允许 LanClip 的专用网络入站 UDP。
- **更新后仍找不到附近设备**：确认两台设备运行的都是包含 UDP 广播备用修复的版本。自检的“自动发现”应显示 mDNS 与局域网 UDP 广播均已启动；若只显示其中一项，请按提示检查防火墙的 UDP 5353 / 45874。
- **配对码错误**：重新在 A 上生成配对码。五次错误后旧码立即失效。
- **文件无法接收**：自动清理后仍超出配额或磁盘空间时会拒绝接收。当前剪贴板引用的批次受保护；可以先复制其他内容再重试，或在设置中调整配额、保留天数、收件箱位置。正在传输时不能更换位置。
- **粘贴的不是文件而是路径**：请确认目标应用支持文件粘贴（如 Finder、资源管理器），且收件箱里的文件未被手动清理。
- **剪贴板被占用**：Windows 上其他剪贴板工具可能短暂占用剪贴板，LanClip 会重试；持续失败会在主窗口显示。

## 验证

```bash
cargo test --workspace
cargo clippy --workspace --all-targets -- -D warnings
cd ui && pnpm build
cargo check -p lanclip-platform --target x86_64-pc-windows-msvc  # 本机 macOS 安装该目标时可做平台编译检查
cargo check -p lanclip --target aarch64-linux-android              # 需要已安装 Android Rust target
```

当前交付记录与仍需真机完成的项目见 [docs/TESTING.md](docs/TESTING.md)。**Windows 真机上的剪贴板、托盘和双机流程尚未验证；交叉编译不能替代真机。**

## 文档

- [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)：组件、配对 / 会话、同步顺序、文件协议和托盘进度。
- [docs/SECURITY.md](docs/SECURITY.md)：安全边界、配对保护、数据存放和仍需注意的风险。
- [docs/TESTING.md](docs/TESTING.md)：自动验证、已做人工探针和双机验收清单。
- [docs/ANDROID.md](docs/ANDROID.md)：Android 客户端范围、权限、构建方式和限制。

## 许可

MIT，见 [LICENSE](LICENSE)。
