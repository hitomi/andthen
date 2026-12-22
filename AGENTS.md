# AndThen 维护指南

## 产品与架构

**AndThen 是以内容为中心的处理与检索工具。** 截图、录屏、剪贴板、划词、导入和创建笔记接入统一内容模型。输入与输出是一次执行中的角色，处理结果和历史命中可直接成为下一步输入。按内容的可用表示、选择和权限匹配内置操作、脚本和 AI。用户决定每一步。复制、粘贴、贴出和导出独立结算。删除核心功能、改变定位或显著改变用户操作前须由用户决定。

AndThen 的唯一应用实现使用 Rust 和 GPUI。Application 调用 Core、Storage、Worker 及设备接口。根 Cargo workspace 包含 `crates/{core,application,storage,desktop,worker}`。macOS 与 Windows 共用这些包，分别从 `crates/desktop/src/bin/{macos,windows}.rs` 启动。只有确认必须保留的单项系统调用才进入 `platform/macos/adapter`。Rust 独立持有入口、主循环、业务对象、应用状态、数据、任务、取消、重试与恢复。GPUI 承担所有自绘界面。Swift 仅提供系统能力与必要的语言桥接。平台不得协调跨模块业务或重组 Rust 已有的数据。

资料库使用 `AndThen-Content-6`。只在空目录新建，遇到未知格式、已选库缺失或损坏时停止并提示。不得扫描、迁移、删除或覆盖个人既有资料库、备份、历史文件、配置和应用。必须保护隐私、并发安全、事务一致性和异常恢复。macOS 使用 `~/Library/Application Support/AndThen Content 6`，Windows 使用 `%LOCALAPPDATA%\AndThen Content 6`，设置及选库在同级 `AndThen Content 6 Settings/SelectedLibrary`。密钥服务为 `AndThen.Content.AI`。试用使用自己的目录和设置。

## 开工与交付

1. 从 [README](README.md) 确认当前产品操作。工作区有本地设计资料时，按 `docs/Architecture.md` 判断目标，`docs/RefactoringPlan.md` 安排实施，`docs/Acceptance.md` 记录新证据。`docs/Interfaces.md` 和 `docs/RustOverlay.md` 补充交互与窗口约束。源码分发、构建与测试无须本地文档。
2. 先设计能在两个平台运行的共享模块。把用户意图、状态、执行、提交、反馈、恢复、取消和关闭一次做完。按完整用户操作拆任务。禁止新增业务桥接、兼容包装、双写或第二套状态机。现有 C 头和设备表不定义新业务接口。
3. 两端共用 `crates/application/src/markup` 的文档与快照、`capture` 场景和 `crates/desktop/src/capture` 的 GPUI 交互。通用编辑、选区、重绘和识别触发留在共享层。两端按同一套规则实现截图、独立编辑、贴图编辑、识别和录屏。设备层禁止维护第二套产品流程。
4. 并行时分配内容与操作、执行与交付、存储与检索、共享编辑器、截图工作台、图像处理与识别、媒体、macOS 设备、Windows 设备的独立负责人和文件范围。主任务统一最终接口、调用方切换、构建资源、集成与签名。先约定输入输出、所有权、取消与资源释放，避免多个任务修改同一调用链。
5. 修改流程时一次更新全部正式入口，移除无消费者的 C 接口、回调、导入清单项及兼容分支。保留有产品价值的测试场景。每个集成节点必须恢复正式构建和可验证状态，不能用临时桩、隐藏错误、删功能或降低覆盖换取通过。
6. 统一内容、操作、执行、留存与派生关系时，可直接重设工作区、存储、查询、输入、设置、AI 和后续操作的内部协议。新增来源无需修改已有处理器，新增操作无需在每个窗口分别接线。临时内容不隐式入库，本地来源关系不隐式外发。交付记录以用户能完成的操作为主，附上消除的业务中转、保留的原生能力依据、实测结果及未测项。Swift 行数、接口数和历史测试数量都不代表完成度。

## 正式构建的硬边界

**先独立完成共享业务，再判定设备依赖。** 只对实际需要的系统能力和正式路径保留的接口核查语言必要性。

1. 无系统依赖的逻辑、交互和状态直接由 Rust Application 或 GPUI 处理。
2. 需要操作系统时，先检查锁定版本的 GPUI、现有 Rust 平台实现和可用的 Rust 系统绑定。能直接调用的 macOS API 在 Rust 平台层实现，隔离 `unsafe`、所有权、线程和生命周期。
3. 必须保留 Swift 时，说明具体 API、Rust 方案的实际阻碍以及最小边界。已有封装、依赖 Apple 框架、涉及原生窗口或“暂时这样方便”均不足以证明必要性。尚未查清的情况记为待迁移，禁止默认永久保留。

- **Swift 不接触数据库。** 仅 Rust Storage 打开、读写、锁定和关闭数据库，执行事务、查询、索引、图片卷和恢复。Swift 不导入 SQLite，不写 SQL，不持有或借用连接、语句、存储对象或读写锁，不发起通用 CRUD。通过 C 接口、闭包、指针或令牌间接操作数据库同样禁止。
- **业务数据单向进入 Rust。** Swift → Rust 只提交原生采集结果、输入事件和系统操作回执。记录、缩略图、草稿、配置、模板、会话、页面快照和任务状态留在 Rust，走 Storage → Application → GPUI。禁止 Rust → Swift → Rust 组装、转发、缓存或二次解析，改成二进制传输也不合格。
- Rust → Swift 只允许调用不可替代的 macOS 能力，传本次调用的必要参数，如要写到系统剪贴板的字节、Vision 要识别的像素。不得夹带业务对象。异步回执仅关联原任务，Rust 复核身份、代次与取消状态。测试夹具必须隔离出正式构建。
- **检查控制流和数据流。** Rust 能独立完成的操作全程留在 Rust。禁止把正文换成结果码、UUID、窗口令牌或空通知后，仍让 Swift 决定或转发下一步。脚本或 AI 答复存笔记、刷新资料库、显示反馈，贴文或脚本转 AI、回答转脚本、开始下一轮对话，均由 Rust Application 和 GPUI 直接完成。普通应用提示与用户明确启用的系统通知分开处理。
- **窗口默认归 GPUI。** 创建、类型、位置、大小、显示、激活、焦点、关闭、重绘和窗口间路由首先使用仓库锁定版本的 GPUI。底层是 `NSWindow` 不能作为调用 Swift 的理由。先查实际 API 和平台实现，确有缺口时优先在 Rust 平台层调用 AppKit，必要时通过 Swift 实现单项系统能力。记录具体缺口、API、借用期限、失效和清理方式。禁止让平台决定展示哪种界面、注册业务会话、组装首帧或转发 GPUI 命令。
- **验收要追到最终效果。** 对每条变更抽查“用户点击 → 业务执行 → 落库或状态更新 → 提示、刷新或新窗口 → 关闭与取消”。用合成数据替换系统设备后，应用仍须走完同一流程。检查实际执行路径和构建产物，同时验证真实调用路径与产品行为。
- 修改边界后检查正式 Swift 编译分支、适配库实际引用、C ABI 及调用链。逐项说明反向参数对应的系统 API。仍有平台读库或回传业务状态时，继续列为未完成。单条记录、按需读取、只读借用和短暂缓存均适用。
- `scripts/check-rust-exports.py --adapter` 逐架构检查设备库实用符号与头文件，拒绝 SQLite、多余及缺失的接口。边界变更时另跑 `cargo build --locked -p andthen-desktop --lib --features mac-adapter --release` 和 `python3 scripts/check-rust-exports.py --production-lib "${CARGO_TARGET_DIR:-target}/release/libandthen_desktop.dylib"`。增加接口须有具体系统 API 和阻碍，删除消费者时一并删除声明、实现和清单项。

## 正式 Rust 入口

以下路径相对于 `crates/`。更新入口时保留产品行为和安全、并发、恢复约束。

| 目录 | 职责与入口 |
| --- | --- |
| App | 从 `desktop/src/bin/{macos,windows}.rs` 及 `application/src/{startup,workspace}.rs` 追踪启动、服务和退出。应用级依赖与任务归 Rust 工作区 |
| Input | `application/src/input` 协调粘贴、投递、恢复和记账。`core/src/input/clipboard/history.rs` 冻结顺序和游标。平台层只负责剪贴板、热键、焦点和辅助功能等设备操作 |
| Capture、Imaging | `application/src/capture` 管理场景、选区、交付、失败和重试，`desktop/src/capture` 管理窗口与工具。`application/src/markup` 持有标注、裁剪、画布及遮挡索引。共享编辑器以 `application/src/markup/paint/portable.rs` 为基础，平台只接确需系统支持的采集、字形、色彩或像素操作 |
| Recording | `application/src/recording` 持有目标、采集计划、开始、停止、回执和登记，`core/src/recording` 核查文件身份。`desktop/src/recorder.rs` 提供 GPUI 控制条 |
| Pins | `application/src/pins` 持有实例、位置、恢复及图层。GPUI `desktop/src/pin` 管理贴窗、编辑、取色、折叠和菜单。原生适配提供色彩转换与媒体设备 |
| Library | 从 `workspace::Application` 与 `storage::live::Live` 追踪数据。查询见 `pages`，字段提取与归一化见 `core/src/search.rs`。普通记录、AI、录屏、恢复与重建必须共用相同规则。卷管理、备份、重新关联及切库见 `application/src/management.rs`、`storage/src/media.rs` 和 `storage/src/archive.rs`。写入日志恢复见 `application/src/images/recovery/live.rs` |
| Intelligence | `application/src/ai` 持有会话、请求、传输、重试和归档。`editor::Session` 与服务目录共用同一工作区。平台负责 Keychain 和系统素材。脚本由 `application/src/script.rs` 调度独立的 `andthen-worker` |
| 自绘界面 | 从 `desktop/src` 查找共享 GPUI 窗口、浮层、工具栏和编辑器，按功能追踪对应 Application 状态 |

上表按正式业务入口定位。截图、编辑、识别和录制仍需统一两端执行路径，不能将现存平台内的业务编排沿用到新模块。

新增来源先查看 `crates/application/src/content/sources.rs` 与对应业务模块。操作定义和执行见 `crates/application/src/operations`。对照 `workspace/tasks`、`library/publish.rs` 和 `delivery` 核查受理、保存与交付。两个入口共用 `crates/desktop/src/operations`，回归用例见 `crates/worker/tests/pipeline` 和桌面 `operation_interaction`。

新流程从 GPUI 意图进入 Rust 应用层，由它调用规则、存储与工作进程，平台端口执行系统操作并返回结果。用完整的共享实现一次替换旧路径。避免在视图中另建数据库连接、读取密钥或启动第二套输入监听。耗时解码、检索和文件操作要避免阻塞主线程。异步结果返回时核对记录、选区或会话身份，防止旧结果覆盖当前选择。

## Rust 与 GPUI

- `crates/application` 编排业务，禁止依赖 GPUI 或 AppKit。`commands.rs` 按窗口区分命令，`commands/browser.rs` 在实际执行时根据最新页面和选中项复核操作。文本编辑与 Markdown 复选框共用 `NoteBuffer` 的原文和新文本协议。`library.rs` 通过 `crates/storage/src/documents.rs` 在持锁的连接上执行事务。`images.rs` 先核对原件，再登记意图、追加缺失图片、提交记录。恢复逐项读取，离线失败不得清除意图。
- 桌面主循环创建并持有 `workspace::DesktopWorkspace`。macOS 工作区用代号绑定一次，退出、重启和服务回调不能越过生命周期。系统回调可能重入，跨回调不得持有 GPUI 或 RefCell 的可变借用。快捷键只传标识符。Rust 用当前目录按类型与 UUID 校验，禁止平台回传整个动作列表或按位置触发。
- 正式资料库通过 `pages::Library` 排队。一个工作区最多一个正在读取的任务和一个待执行任务。查询只在 Rust 保留原页、卷状态和最新回执，Swift 不得借用页面或取回单条业务记录。系统交互由 Rust 解析目标后只下发该操作必要的参数。GPUI 和跨窗口命令从工作区取同一帧。不要让平台按记录传回默认 SQLite 卷的状态，也不要把同步读取引入正式窗口。
- `management::Manager` 串行处理存储操作与卷清单更新。`StorageCommand` 在 Rust 中直接执行，平台的 `Request` 不接收卷操作或数据库回执。确认与当前窗口代次、任务、文件身份绑定。不可把空回执当作批准。只在空白临时目录验证中断封卷、原位替换、离线、待写入恢复与备份恢复。不得删除无法证明归属的文件或旁文件。
- `ai::transport::Call` 拥有普通 HTTP 任务，`ai::http` 处理请求、超时和流式协议。保持 Keychain 标识与冻结的 URL 一致。请求体交给传输层时所有权只移动一次。用回环服务测试取消、分片、重定向和错误，不要把真实凭据或用户输入送给测试服务。
- 后续操作编辑器保存在工作区内。GPUI 的 `action.*` 直接调用 `editor::Session`，试运行走后台任务，完成后由原会话核对版本。保存由 Rust 直接提交，平台只接收系统确认和复制等请求。窗口关闭需解除输入法组合状态，不能销毁草稿。验证切换、保存冲突、取消后重跑、关窗和重开。
- AI 活动会话由 `ai/directory.rs` 管理。业务会话句柄留在 Rust。按实例核验迟到的回调，防止同 UUID 的历史对话重开后被旧任务覆盖。聊天共用 `ai/chat.rs` 的不可变帧，禁止将对话历史和图片重新放进面板 JSON。模板、参数和预览要复用核心规则。
- 资料库命令从 GPUI 经 `commands` 发出，`commands/panels.rs` 与 `commands/batch.rs` 持有面板和批处理会话。AI 的草稿、排除轮次与请求状态由 Rust 会话管理。录屏复核与重关联走 `recording/media.rs`，异步读取之后重新核对文件和目录版本再提交。Swift 适配器只转换原生 API 的参数和结果，新增业务决策放在应用层。
- `crates/application/src/local.rs` 使用单个后台连接访问 Windows 本地库。只保留当前页预览。主动读取剪贴板时复核序列，禁止在未启用历史时后台采集。原图用 `crates/storage/src/media.rs` 写入。macOS 默认卷复用同一条追加路径，由 Rust 管理主库锁并使用已核对的摘要。恢复测试要包含卷已提交、主库记录尚未发布的中断点。未知写入意图应安全中止。
- `crates/core` 是纯规则库，正式业务直接使用 Rust API，无需 GPUI、AppKit、网络或数据库连接。不得以已有 C 导出为新增业务调用方式。
- `crates/storage/src/connection.rs` 管理系统 SQLite 连接与快照输出。连接、锁、PRAGMA 和故障注入全部封装在 Rust Storage 内。`catalog::record` 在同一记录事务内维护正文、排名、附件、图片引用、默认索引和使用事件。目录和图片卷修改用临时库验证事务和引用。新卷与追加图片走 `recovery::complete_write`，在同一事务内核对操作和回执。中断后走 `recovery::resolve`，检查实际目录差集。不要在普通写入时遍历全卷。备份与恢复按 `archive/plan.rs` 的顺序执行。主库读取视图与卷预留在锁内完成。完整备份最后发布主库，恢复只从备份相邻目录取卷。
- `crates/desktop` 管理唯一的 GPUI 事件循环。`chrome.rs` 负责自绘窗口栏，`shell.rs` 负责主窗口和路由，`qr.rs` 绘制二维码界面，生成与交付规则在应用层。`crates/application/src/platform.rs` 定义平台协议，`crates/desktop/src/platform` 分别接入 AppKit 和 Win32。Windows 热键注册在句柄释放时注销。保留系统文件选择器、权限提示和输入法。
- 资料库主窗口由 `crates/desktop/src/library.rs` 和同名目录绘制。保持统一的 GPUI 视图树，原生视频输出仅覆盖播放区域。`application/src/pages.rs` 从 `storage/src/documents/browse.rs` 读取记录，构建不可变页面。GPUI 直接消费 Rust 卡片和缩略图，按记录 ID 和版本复用资源。Rust 持有页面、候选索引、日期格式与媒体探测，不向平台发送业务快照。只有 Rust 可解码记录。笔记编辑与删除流程分别在 `application/src/notes.rs` 和 `removal.rs`。Rust 在命令出队时重新核对目标记录和编辑会话，避免按列表下标写入。提示使用浮层。
- 业务路由与窗口身份留在 Rust。必要的系统调用仅借用本次所需的原生句柄，标题按语言显示。资料库命令和页面更新排入同一 Rust 事件队列，出队先核对 GPUI WindowId。禁止把查询、写入任务或可回调的存储操作交给平台。窗口创建时合并重复请求，关闭只释放对应视图。跨窗口命令排队交付，弹出模态对话框时不能持有 GPUI 的可变借用。不要启动第二套监听器或创建第二个资料库实例。
- GPUI 负责浮窗与菜单，平台扩展只处理 GPUI 未提供的原生属性。不得替换 GPUI 所有的 contentView 或 delegate。纹理通过 `raster` 按窗口与槽位发布，替换和关闭时释放，不能把整屏图放进每帧 JSON。
- 截图、独立编辑器和贴图编辑器共用 Rust 文档与 GPUI 标注工具。原生相机仅注册设备和回传采集结果，不接收场景、图层、撤销栈或合成任务。交接录屏直接复用 Rust 冻结帧和目标身份。应用窗口内让 GPUI 判断鼠标命中，菜单打开时底下的画布不能抢走点击。以屏幕自己的像素比例计算预览，支持原点为负、混合缩放和纵向屏。
- `crates/worker` 使用 QuickJS-NG，单任务进程读写 JSON。脚本辅助函数来自 `crates/worker/prelude.js`。禁止把应用对象、文件系统、网络或密钥暴露给脚本。

### Windows 构建

- 在 Windows 的 PowerShell 中使用稳定版 MSVC Rust、Visual Studio C++ 工具和带 `rc.exe`、`fxc.exe` 的 Windows SDK。从根目录运行 [构建脚本](scripts/build-windows.ps1)，检查输出目录下的 `AndThen.exe` 和 `andthen-worker.exe`。两个文件必须同目录。
- 从 `crates/desktop/src/bin/windows.rs` 和 `crates/desktop/src/platform/windows` 核对启动与系统调用。正式链接、窗口行为、多屏、全局快捷键和媒体设备在 Windows 实机验收。

### macOS 构建和适配边界检查

- 根目录使用 Cargo。设备静态库由 `swift build --package-path platform/macos/adapter -c release --product AndThenMac` 构建。最低系统 macOS 26.0，需要含 macOS 27.3 控制权限 API 的 SDK。核对 `platform/macos/adapter/Sources/CAndThenDesktop/include/AndThenDesktop.h` 与 `crates/desktop/src/platform/macos.rs` 的字段顺序、对齐、定宽类型、长度与借用、释放规则。
- 用 `ANDTHEN_OUTPUT_DIR="$(mktemp -d)" scripts/build-app.sh release` 隔离验证。静态库链接至 `andthen-mac`，主程序和 worker 分别签名。GPUI 交互在临时库验收，禁止默认打开日常库。
- 按改动范围运行 Cargo 测试。跨模块集成执行 `cargo test --locked --release --workspace`，跨端检查不能代替 Windows 设备及原生 MSVC 链接。
- 同一批相关修改收束后集中执行跨端检查、工作区回归、Clippy 和打包。协调 Cargo 目标目录，避免重复构建等待。允许必要的局部编译和定向测试。

## 依赖与语言资源

- 切换资料库章节时，`browse/navigation.rs` 保管非活动章节与请求代次。返回结果要核对代次后才能覆盖页面和选择。历史列表、匹配数量和清空必须使用同一个 `ClipboardFilter`。未知分类应解码失败。用户显式清空全部时，先取得独立快照，提交前重新核对。
- 笔记保持一份编辑基线。后台写入在存储锁内核对取消状态并推进基线。新输入、退出或显式保存要取消旧任务。异步 UI 回写不得丢弃新草稿。AI 历史归档与启动恢复共用 `intelligence/archive.rs`，来源复核见 `intelligence/source.rs`。AI 发出请求前先持久化调用记录，流式检查点可异步，结束时同步写入最终状态。界面代码不要进入 `store.locked`。
- GPUI 使用双语标签，动态消息在 Rust 中本地化，确需 Swift 的系统文案用 `String(localized:)`。枚举展示使用 `label`。不要将译文写回绑定键、状态或脚本参数。用户输入、代码和历史原文按原值显示。内置操作仅在定义匹配时翻译名称。
- 两种语言的 `platform/macos/Resources/*.lproj` 同步维护。`Localizable.strings` 仅保留设备适配使用的文字，按源码分组。`InfoPlist.strings` 处理系统权限。检验占位符、单复数和按钮宽度。使用 `scripts/build-app.sh` 将资源放在主包再签名。测试可用独立试用环境分别指定 `-AppleLanguages '(en)'` 和 `-AppleLanguages '(zh-Hans)'`，不修改全局偏好。

## 改动时要保留的行为

- **输入**　⌥⌘C 使用本次复制产生的新剪贴板内容。不要用辅助功能读出的选文比对正文。保留对未更新、敏感标记、明确来源冲突和失焦的保护。⌥⌘V 要能返回外部应用和本应用的表单输入位置。一次确认只插入一次，不额外发送回车。
- **历史**　重复复制更新排序并保留首次创建时间和事件。模板的应用与网址来自同一次复制。去重采用 `ClipboardIdentity`，文本保留原始 UTF-8 字节，文件列表保留原顺序，不能使用检索归一化结果。清空操作区分全部与当前筛选的所有页，执行前核对范围内记录是否变化。笔记保存冲突要保留本地草稿。
- **截图和录屏**　区分 AppKit 屏幕坐标、捕获坐标和像素。覆盖负原点、竖屏、上下排列和不同缩放。普通框选使用冻结帧，按住空格键使用实时窗口。框选前的「上次选区」只恢复范围，全局「截取上次区域」直接复制并保存。资料库、缩略图与转入窗口的选区各自独立编辑，保存时保留原记录版本检查。转录屏时继承目标，排除边框和控制条。停止后确认视频属于本次录制，再登记到资料库。
- **贴窗**　区分原件、贴窗实例和临时显示状态。多实例可以共享底图，各自保存标注和布局。删除历史不关闭贴窗。自动运动和显示器暂时离线引起的位置变化不能覆盖原布局。笔记允许勾选任务，普通文字保持原内容。取色点和拖动状态由每实例的 `pins::sampler` 维护。异步滤镜、编辑和导出回写需要核对当前贴窗实例、图片代次与编辑版本。
- **存储**　文字与图片卷分离。图片离线时保留可检索的主库信息。不要按年限、数量或容量自动删除历史。修改引用、清理或迁移逻辑时验证共享原件、离线卷、失败恢复和备份独立性。用独立目录测试恢复，不能覆盖日常库。
- **后续操作**　资料库侧栏入口在存储管理上方。GPUI 的 `library/actions` 左侧选择、右侧编辑，Rust 的 `editor::Session` 随工作区保留草稿并在切换操作和退出时校验未保存的修改。由 Rust 维护后续操作跨类型排序，按类型和稳定 ID 保存工具栏与快捷键配置。复用 GPUI 的 `quick/actions` 和 `library/strip`，显示类型图标和名称。执行前核对操作定义，脚本只处理文字，文件路径需明确选择。
- **操作参数**　模板与脚本共用 Rust 参数定义和校验。GPUI 编辑器修改定义，执行界面只改本次值。单个下拉选项走工具栏菜单，多参数走气泡或编辑器。AI 单次展开 `{{param.key}}`，提交时固定参数和输入快照。脚本通过子进程传入 `params.key`，不得拼接为源码。保留无参数脚本的单参数调用约定。验证参数作用域、默认值和取消后重开。
- **AI 与脚本**　用户主动调用 AI 直接提交并自动留存，各入口不弹发送确认。切换模型只更新选择。保留服务地址校验、钥匙串隔离和重试快照。两类快捷操作使用 GPUI 的 `assistant`，展开复用资料库聊天和参数编辑控件。脚本只在用户明确选择或按下绑定快捷键后运行，关闭气泡时取消任务，展开时复用原任务和结果。脚本工作进程必须在创建应用、打开资料库和注册监听之前分流，保留运行时间、内存和输出限制。日志不要打印正文、密钥或用户网址。
- **桌面界面**　自绘内容使用 GPUI，复用 `chrome`、`overlay`、`library/style` 的窗口栏、工具按钮与软阴影。提示、进度和警告不挤压正文。检查键盘导航、焦点归还、减少透明度与减少动态效果。浮窗点击外部应收起工具栏，关闭贴窗要有独立入口。

## 验证

开发过程中按改动范围和风险选择验证方式。只在集成节点集中打包。

| 改动范围 | 验证方式 |
| --- | --- |
| 仅修改文档 | 核对内容、链接和差异，运行 `git diff --check` |
| 仅调整 UI 外观 | 编译并查看受影响的界面，检查相关交互状态。需要用户确认的视觉细节，等确认后再考虑补充回归测试 |
| 单个功能或缺陷修复 | 复现问题，运行覆盖该功能和相关边界的测试 |
| 共用组件或跨模块改动 | 沿调用链检查受影响的模块，运行相关测试并验证模块间的衔接 |

按模块运行 Rust 核心、存储安全和 Application 集成测试。关联功能收束后集中验证 GPUI 交互、macOS 原生适配、Windows 编译和隔离打包。集成阶段结束时恢复正式路径的可编译和可验证状态。Windows 实机结果单独记录。

```sh
cargo test --locked -p andthen-core --lib
cargo test --locked -p andthen-storage --lib
cargo test --locked -p andthen-application --lib
# 需要已登录的图形桌面，使用合成图片和独立临时资料库
cargo test --locked -p andthen-desktop --features editor-probe --test editor_interaction
cargo check --locked --target x86_64-pc-windows-msvc -p andthen-application --lib
```

测试使用临时资料库、独立剪贴板和合成数据。归档回归要实际覆盖多卷、重复图片、分页、离线检索和重新接回。新增业务用例直接覆盖 Rust 正式入口，GPUI 操作在实际桌面包验证。

### 平台场景

使用 `swift test --package-path platform/macos/adapter -c release` 运行原生 Vision 设备契约，只读取合成测试图。跨端验证在安装了资源编译器的主机执行 `cargo check --locked --target x86_64-pc-windows-msvc -p andthen-desktop --bin windows`。非 Windows 的 debug 检查使用 GPUI 开发期占位着色器，验证正式资源须在 Windows SDK 环境构建。

合成输入和回环服务使用独立临时库。脚本进程由 `crates/worker/tests` 验证。录屏、显示窗口和真实设备操作只在有授权的图形会话中执行。按需测试不同语言、二维码导出尺寸、媒体损坏和多屏显示。分别记录自动测试、设备实测与未覆盖场景。

### 手工回归

1. 用无敏感信息的浏览器选文触发 ⌥⌘C。在外部输入框和 AndThen「添加服务」名称框各用 ⌥⌘V 确认一次，检查内容、次数和焦点。
2. 在另一块屏幕上分别吸附和实时截取非前台窗口，检查来源应用、即时复制、缩略图、窗口化编辑和标注重开。
3. 在横竖屏接缝附近从框选转入静音录制，在计时条停止并回放。核对范围、控制条排除和光标开关。双音轨同步需要单独实测。
4. 用本机模型翻译测试文字，从气泡展开追问，重开同一对话。将同一内容贴出两次，删除测试历史后核对贴窗独立存续。
5. 在临时库测试笔记勾选、窄窗口空列表和取消选择。改动归档时另用独立测试目录完成备份、断开图片卷、重新接回和恢复。

### 打包与交付

版本和构建号在 `platform/macos/Resources/Info.plist`。保持部署目标、应用标识及 AVKit 链接检查一致。验证包放在新目录，避免替换运行中的应用或结束临时试用。

```sh
output="$(mktemp -d)"
ANDTHEN_OUTPUT_DIR="$output" ./scripts/build-app.sh release
codesign --verify --strict "$output/AndThen.app"
.githooks/pre-commit
git diff --cached --check
git status --short
```

提交前在 Git 仓库根目录运行 [pre-commit](.githooks/pre-commit)。它在本机用暂存的 `.gitignore` 核对完整索引，并检查个人目录、私钥和常见服务凭据。命中时只列类别和文件名。可用 `git config --local core.hooksPath .githooks` 为当前克隆启用自动检查。不要覆盖已有的自定义钩子。

规则不能识别所有敏感信息，也不检查提交作者、提交说明或旧历史。提交前仍需审阅 `git diff --cached` 和文件清单，公开前核对 `git log --format=fuller`。不要提交签名身份、凭据、个人资料库、录屏、构建产物或本地设计材料。

使用 `git archive` 从已核对的提交导出源码。应包含 Cargo 工作区与锁文件、实际需要的设备适配、资源清单、构建脚本、测试、提交钩子、根目录说明和 MIT 许可证。解压到空目录，检查 `LICENSE`、说明链接以及构建脚本和钩子的执行权限。

### GitHub 自动发布

[Release macOS and Windows](.github/workflows/release.yml) 并行构建 macOS 和 Windows。macOS 使用 [xcode-27 镜像](https://github.com/actions/runner-images/blob/main/images/macos/xcode-27-arm64-Readme.md)，仅发布 Apple Silicon（arm64）包，最低系统版本以 `platform/macos/Resources/Info.plist` 为准。本地构建保留原签名设置，发布包使用独立自签名身份。Windows 使用 `windows-2025` 和 x64 MSVC 工具链生成未签名的便携包。

两端分别缓存 Cargo 依赖及其编译产物。仅从 `main` 成功构建后写入缓存，标签构建只读取。Rust、SDK 或依赖变更后可在 `main` 手动构建预热。命中缓存仍构建主程序与 Worker，重新打包并校验。签名材料和发布包不进入缓存。

1. 发布前在本机完成相关模块和平台验收。CI 不运行测试或 Worker 自检。Windows 本地脚本默认保留自检，CI 使用 `-Package`。核对应用版本、递增的构建号和 README，检查目标提交已进入 `main`。在 Actions 里从 `main` 手动运行只生成 `signed-macos` 和 `windows-x86_64` 两份构件，保留 7 天，分别下载验收。
2. 仅在获得发布授权后推送指定标签。`scripts/release-version.sh "$tag"` 可在本地校验。版本须与 `CFBundleShortVersionString` 一致，`vX.Y.Z` 发布正式版，`-alpha.N`、`-beta.N` 和 `-rc.N` 生成预发布版。普通分支提交不发布。
3. 工作流检查版本与源码。macOS 在临时钥匙串签名，解压后核对主程序和 Worker 的签名及证书。Windows 核对 ZIP 内的两个程序、许可证和第三方依赖说明。两端成功后，单独的发布任务确认两个构建均来自当前标签指向的提交，复核两份 SHA-256，再创建同一条 GitHub Release。
4. 检查发布版本、预发布标记、`AndThen-$tag-macOS-arm64.zip`、`AndThen-$tag-Windows-x86_64.zip` 和各自的 `.zip.sha256` 文件。按[下载与安装](README.md#下载与安装)验证。已发布标签不移动，修复后递增版本或候选编号。可见窗口和录制等实机验收仍需单独进行。

**签名初始化与轮换**　日常发布不创建证书。新仓库先在 GitHub 建立 `release` Environment，部署来源限制为 `main` 分支和 `v*.*.*` 标签。只给可信维护者发布标签和修改工作流的权限。在仓库外使用 `scripts/create-release-certificate.sh /absolute/path/AndThen.p12` 创建加密备份，密码另存。把输出的 SHA-256 去掉冒号并转成小写，单独一行写入 `.github/release-certificate.sha256`。用 `gh secret set ANDTHEN_P12_PASSWORD --env release` 交互输入密码，再用 `/usr/bin/base64 -i /absolute/path/AndThen.p12 | gh secret set ANDTHEN_P12_BASE64 --env release` 保存证书。操作前确认 gh 指向正确的仓库。只提交公开指纹，禁止在日志、仓库或构件里存放私钥、密码和钥匙串。轮换会改变签名身份，需告知用户可能要重新授权。
