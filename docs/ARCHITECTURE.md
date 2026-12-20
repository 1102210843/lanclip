# 架构

## 工作区

```
crates/core        平台无关：模型、配对 / Noise 封装、协议、分片、文件规则、进度视图
crates/platform    系统适配：剪贴板、钥匙串、配置、mDNS、配对和会话网络、托盘图标渲染
src-tauri          Tauri 宿主：运行时 actor、剪贴板线程、文件任务、托盘、命令、窗口生命周期
ui                 Vite + TypeScript 界面，只接收 AppSnapshot，不接收正文 / 文件内容
```

## 进程与线程

- `clipboard_service` 是单独的阻塞线程：每 250 ms 读一次系统剪贴板，处理写入请求。它对自动写入保存 `(sequence, fingerprint)`，监听线程看到这次变化时不会把它送去同步。它把剪贴板变化送入 actor。
- actor 是 Tokio 任务，独占设备身份、对端公钥 / 预共享密钥、同步版本、进行中的发送和接收。所有 UI 命令通过同一有界事件通道进入 actor。网络读写、文件枚举 / 流和磁盘清理是它派生的工作任务，结果通过事件回到 actor。
- 每个已配对连接有独立 reader / writer 任务，共享 `Arc<Mutex<Noise TransportState>>`。只持有锁执行一次加密或解密，不跨 await。每个连接写权限由 actor 发到该连接的无界消息通道；应用层传输窗口限制实际在途文件块。
- actor 每 250 ms tick 一次：发布 UI 快照、检查配对过期、尝试重连、更新收件箱占用。发布前会序列化去重，托盘和界面使用同一份 `AppSnapshot`。

## 身份与配对

- 安装身份是 X25519 密钥。`DeviceId = SHA-256(public_key)[..16]`，指纹是 SHA-256(public_key)[..4]。身份密钥和每对设备的 32 字节预共享密钥在系统钥匙串；配置只包含设备名称、公钥、已知地址、启用状态、收件箱设置。
- 配对码是 8 位无歧义字符（不含 I/O/0/1），显示为 `ABCD-EFGH`，两分钟有效，同一轮五次认证失败后失效。
- 配对流程（TCP，明文 prelude 仅说明这是配对连接）：
  1. 发起方发送 `Start`：版本、长期公钥、随机 nonce、SPAKE2 第一条消息；响应方回 `Reply`。两个 SPAKE2 实例使用同一个 domain identity，以规范化配对码作为密码。
  2. `finish_pairing` 计算双方 long-term key、nonce、两条 SPAKE 消息的 transcript hash，用 HKDF 派生两个方向的 AEAD key 和 PSK。
  3. 双方各发一条 AEAD 加密的名称。响应方 UI 显示名称、指纹、地址；用户允许后才发加密的 Decision。发起方只有读到 `true` 才保存配对。
- 任何一步失败都不保存信任。所有对端单独存密钥。新增配对不会覆盖旧配对；重复配对同一设备会替换旧密钥并关闭旧会话。

## 启动网络自检

- actor 启动后约 30 秒一次、首次立即在阻塞线程运行 `platform::network::inspect`，把结果作为 `NetworkChecked` 事件送回。`NetworkCheckView` 汇总本机非虚拟 IPv4 接口、TCP 端口（默认或临时端口）、mDNS 服务状态，以及 macOS 本地网络权限提示 / Windows 防火墙和网络配置文件状态。结果和 UI 只是观察值，不修改系统网络配置。
- 应用启动时绑定 TCP 监听并启动 mDNS（注册 + 浏览）；Windows 的监听会自然触发防火墙授权。macOS 上仅靠 BSD/mDNS 套接字没有可靠触发本地网络 TCC 提示，因此直接链接 `Network.framework` 的 C API：`crates/platform/src/local_network.m`（由 `build.rs` 用 clang 编译并在主二进制内链接）启动一个浏览 `_lanclip._tcp` 的 `NWBrowser`。该原生接口会触发系统“本地网络”授权提示；`ready` 视为已授权，`failed` 或带错误的 `waiting` 视为未授权/网络不可用，启动阶段显示待授权。状态经过原子变量在每次 tick 读取并刷新 UI。
- Windows 通过 PowerShell 读取 `Get-NetFirewallProfile` / `Get-NetConnectionProfile`，脚本失败时显示未知并给出指引；该查询不需要管理员权限，也不会改防火墙规则或自动提权。macOS 浏览器权限状态只表示与自身 `_lanclip._tcp` 浏览相关的 TCC 授权结果；更换系统权限后点“重新检查”会重新启动 NWBrowser。
- 配对页 / 主界面“本机地址”与自检共用同一套非虚拟局域网接口过滤，避免把 VPN、虚拟机或桥接地址当成应手动输入的地址。自检只验证本机条件，不能从一台设备验证另一台是否同网段、路由器是否开启 AP 隔离。曾拒绝权限不会自动重新弹窗；提供“打开网络设置”（macOS 本地网络隐私面板 / Windows 安全中心防火墙页）和“重新检查”。

## 会话

- 发起方先写 `LCP1`、模式 `2` 和自身 DeviceId 作为路由提示；服务端只在已配对且启用的记录中选择对方的固定公钥和 PSK。提示本身不构成认证，真正的认证由 Noise 完成。
- Noise 参数：`Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s`，双方都预置本地私钥、固定对端公钥和 PSK。握手后再次比较 `get_remote_static()` 与固定公钥。
- 握手后双方通过加密通道交换 `Hello {protocol_version, device_id, name}`；版本、DeviceId、名称长度不合法就关闭。名称可在会话中确认，对端记录会更新。
- 应用帧使用长度前缀的 postcard 编码。序列化消息超过 16 KiB 时，`Fragmenter` 拆为带 message id / index / total 的 16 KiB 分片，`Reassembler` 在 4 MiB 上限内按序重组。Noise 密文长度上限 65,535，外框另有最大长度。
- 自动重连只由 DeviceId 较小的一端发起；两端都监听。连接失败后按指数退避（1、2、4… 最多 30 秒）并加抖动重试。已知地址和附近的 mDNS 地址都作为候选，最多 16 个；连接尝试 / 握手有超时。新连接替换同一对端的旧连接。
- `CloseRequested` 只隐藏窗口；退出托盘才结束进程。macOS 的 `RunEvent::Reopen`（点击 Dock 图标且没有可见窗口）会调用 `tray::show_main` 显示并聚焦主窗口；单实例插件在重复启动时也执行相同恢复，阻止第二份进程。登录启动带 `--hidden`。Windows 恢复入口为托盘菜单和重新启动应用。

## 同步顺序

- 进程启动生成随机 epoch。本地复制 `counter += 1`，版本为 `(epoch, counter, device_id)`。接收事件时只接受严格大于 `max(current_version, active_incoming.version)` 的版本，否则回执 `AlreadyCurrent` 或 `Superseded`。
- 本地复制（包括暂停时和不可共享内容）先更新本机 current version，并取消所有旧传输；这使旧剪贴板内容不会迟到覆盖新意图。成功写入远端文本 / 完整文件后，current version 才变成远端版本，同时取消本机旧发送。
- 文本直接发往所有在线且启用的对端，每个对端有独立 Ack；文件发送对每个对端有独立 `OutPeer`、取消标记、确认字节 watch channel、准备 / 传输 / 完成阶段。
- 收到文本后先检查暂停、启用和版本，再串行调用剪贴板线程写入。写入成功才回执 Applied 并更新版本。不能原子地“先检查版本再写操作系统剪贴板”，因此存在极短竞态：用户恰好在检查之后再次复制，可能会短暂出现旧内容。界面复制到的下一条本地事件会重新成为最新版本。
- 文件的事件比文本多出以下步骤：Offer → Accept → 若干 FileChunk / FileEnd → FileComplete → Ack。发送端应用窗口 512 KiB：当前 offset 减去接收端累计确认字节达到窗口就等 watch 更新。每个 FileChunk 16 KiB；接收端文件任务每写一块回 FileProgress，Sender 用其推进窗口和进度。
- 接收端 actor 验证文件序号、偏移、声明大小和消息顺序；文件任务再验证实际大小、SHA-256、flush 和最终重命名。任一步失败并不改剪贴板。

## 文件

- `collect_files` 递归收集普通文件、隐藏文件、空目录，排序以稳定；任何 symlink / 重解析点 / 特殊文件拒绝整个选择。`SourceEntry` 记录源路径、大小、修改时间。发送时打开文件读取声明长度，结束后再读一个字节并比较修改时间，发现变化则失败。
- 接收用 `prepare_manifest`：禁止绝对路径、`..`、空分量、缺失父目录和重复项；macOS 只替换不能作路径的字符，Windows 还处理 `<>:"|?*`、尾随点和空格、CON/PRN/AUX/NUL/COM1..9/LPT1..9 以及大小写冲突；重名加 ` (2)` 等后缀。因此 `safe_path` 永远位于批次目录内。
- 接收批次在 `Inbox/.incoming/<timestamp-event>` 写入，全部成功后原子 rename 到 `Inbox/<timestamp_shortid>`，再把该批次里每个顶层项目的绝对文件 URL 写到系统剪贴板。剪贴板指向项目本身，而不是多包一层批次目录。
- 收件箱配额默认 20 GiB，至少 256 MiB 可修改；Offer 时检查配额与磁盘剩余（额外留 64 MiB）。每个提交成功的批次都写入收件箱根目录的 `.lanclip-batches.json`（名称、字节、文件数、创建时间）；只有索引中登记的批次才能自动删除。索引缺失或无法解析时不自动删除任何未知目录，避免误删用户文件。
- 自动清理策略由纯函数 `inbox::plan_cleanup` 决定，actor 只执行返回的批次：
  - 默认保留 7 天（设置可改为 0–365 天；0 关闭按天清理，仅按配额清理）。到期的最旧未保护批次先删除。
  - 如果现有字节 + 待接收文件 + 未登记开销超过配额，按由旧到新删除未保护批次，直到放得下；仍然放不下就拒绝 Offer，不先删文件。
  - 用量达到配额 90% 时，继续删到约 80%；下限是 `max(80%, 剪贴板保护 + 待接收 + 开销)`。单个大文件本身超过 80% 时不会为了达到 80% 而删空其他文件。
  - 「保护」包括当前系统剪贴板中的文件 URL 所在批次以及当前仍在发送的收件箱源文件。若无法读取剪贴板，临时保护所有已登记批次。正在接收的 `.incoming` 临时目录从不计入配额、也不参与清理；取消 / 失败批次直接清理。
- 用户可在设置中通过 Tauri 原生文件夹选择器或绝对路径输入更换收件箱。新目录必须是空文件夹或已有 `.lanclip-batches.json` 的 LanClip 收件箱；非空且未登记的目录被拒绝，防止误用过宽的目录（例如主目录）作为收件箱。更改后旧位置文件不迁移、不再由新位置索引管理；新位置创建或沿用其自己索引，并在无活动接收时清掉新位置 `.incoming`。
- 单实例进程在启动和更换收件箱目录时会删除 `.incoming` 下的残留半成品（只可能在崩溃 / 断电后遗留）；清理在启动后第一次 tick、每分钟、接收完成之后以及新 Offer 决策前执行。收件箱 UI 占用只统计已完成文件（不统计 `.incoming` 和索引文件）。手动删除或修改已登记批次会让索引字节数高估，从而更保守；读取失败则下一轮重试。剪贴板只保护“当前”引用，用户必须知道手动清理或之后剪贴板被替换后，旧引用可能失效。
- 每对端每事件最多 10,000 项。文本上限 256 KiB。文件传输失败即丢弃：发生错误、取消、断线或被较新事件取代时，丢弃现有临时批次并取消关联任务，不续传、不自动重传、不把失败内容放入离线队列。连接监督会为之后的新复制重新建立连接，但不会重放已失败的文件事件。用户主动重新复制或手动发送属于新事件。Windows 剪贴板暂时被占用时只重试本机写入，不会发起网络重传。
- macOS 通过 `NSURL` + `NSPasteboard.writeObjects` 提供文件 URL；读取用 pasteboard item 的 file URL 类型。Windows 通过 `CF_HDROP` / `DROPFILES` 与 `CF_UNICODETEXT`。

## 进度与托盘

- `TransferView.percent()` 只用于活动传输，上限是 99；完成并提交后该视图被移除。0 字节清单进入 Finalizing 时才显示 99。
- `ProgressSummary` 对所有活动对端 / 方向按字节加权；只要有一个 Preparing，就不显示假百分比。
- 平台任务用同一个 `ProgressSummary` 和 `TransferView` 渲染托盘：macOS 模板图标 + 环形进度 + `↑ 42%` 文本，Windows 彩色环形图标 + 精度在 tip / 菜单。图标由 `tray_icon.rs` 的 SDF 绘制器在本地生成 64×64 RGBA，不依赖字体或网络。
- 更新来自 actor 的 tick（250 ms），避免每个网络分块都重画菜单。鼠标提示和托盘菜单同时显示精确字节、文件计数；每个活动传输的菜单项以 `cancel:<transfer_id>` 为 id，点击会走与主窗口相同的取消路径。
- 空闲 / 暂停 / 错误分别有独立托盘状态图标；暂停会取消文件传输。
