# AndThen 维护指南

这是原生 macOS 应用的源码仓库。先读 [README.md](README.md) 了解用户操作。构建和测试只依赖仓库内的源码与 Apple 工具链。本地可能有设计文档、交互稿和旧验收记录，干净检出中没有这些文件。不要让应用、测试或说明链接依赖它们。

## 从哪里开始

`Package.swift` 使用 Swift tools 6.0、Swift 5 语言模式，最低系统 macOS 26.0。构建需要包含 macOS 27.3 控制权限 API 的 SDK。保留较新 API 的可用性检查。`Sources/AndThen/` 中的 macOS 宿主依赖本地包 `Packages/AndThenCore`。规则包使用 Swift 6，独立编译，不能反向依赖应用、AppKit、SwiftUI 或平台服务。平台适配器留在宿主。

| 目录 | 职责与入口 |
| --- | --- |
| App | `Launcher.swift` 处理启动和应用生命周期，`Workspace.swift` 组装服务，`FollowUp.swift` 管理稳定身份和排序，`FollowUpRunner` 校验操作快照并分派 AI 与脚本，`Contracts.swift` 定义记录与使用事件，`Surfaces.swift` 提供共用界面组件 |
| Input | `Shortcuts` 注册快捷键，`Focus` 跟踪原输入位置，`Clipboard` 读取与写入，`InputCoordinator` 协调划词、专用复制与粘贴 |
| Capture、Imaging | `CaptureController` 管理屏幕采集和窗口，`CaptureEditSession` 跨窗口保留复制意图和重试，`MarkupSession` 持有裁剪、撤销、遮挡和快照，`CaptureOutput` 负责交付，`VisionImageReader` 负责识别 |
| Recording | `RecordingDraft` 与 `RecordingPlan` 定义选区和目标，`RecordingCommands` 为工具条与全局快捷键提供相同的判定和执行入口，`ScreenRecordingStream` 负责采集，`RecordingController` 管理停止与保存 |
| Pins | `PinController` 管理多窗口，`PinSession` 表示单个贴窗，`PinMotion`、`PinColors`、`PinNote` 和 `PinVideo` 分别处理具体交互 |
| Library | 从 `LibraryStore` 追踪读写。`DraftWrites`、`ImageOperations`、`MediaOperations`、`PinRecovery` 和 `StorageOperations` 各自封装原子操作。检索、图片卷、归档和恢复分别见 `LibrarySearch`、`ImageVolume`、`LibraryArchive`、`LibraryRecovery` |
| Intelligence | `AITemplate`、`AIController`、`AITransport` 分管变量、会话与发送。脚本由 `ScriptController` 调度，运行在独立的 `ScriptWorker` 进程 |
| Views | `LibraryRoot`、`LibraryModel` 和 `LibraryBrowser` 负责资料库导航、选择与浏览。权限、设置、笔记和二维码也在这里 |

沿现有调用链修改，优先复用服务和可替换实现。界面通过已有控制器读写，避免在视图中另建数据库连接、读取密钥或启动第二套输入监听。耗时解码、检索和文件操作要避免阻塞主线程。异步结果返回时核对记录、选区或会话身份，防止旧结果覆盖当前选择。

## 依赖与语言资源

- 历史列表、匹配数量和清空必须使用同一个 `ClipboardFilter`。未知分类应解码失败。用户显式清空全部时，先取得独立快照，提交前重新核对。
- 笔记保持一份编辑基线。后台写入在存储锁内核对取消状态并推进基线。新输入、退出或显式保存要取消旧任务。异步 UI 回写不得丢弃新草稿。AI 发出请求前先持久化调用记录，流式检查点可异步，结束时同步写入最终状态。界面代码不要进入 `store.locked`。
- SwiftUI 静态文案用本地化字面量，动态消息和 AppKit 文案用 `String(localized:)`。旧枚举值仍用于配置和归档，展示使用 `label`。不要将译文写回绑定键、状态或脚本参数。用户输入、代码和历史原文按原值显示。内置操作仅在定义匹配时翻译名称。
- 两种语言的 `Resources/*.lproj` 同步维护。`Localizable.strings` 按源码分组，`Library.strings` 处理资料库特有语义，`InfoPlist.strings` 处理系统权限。检验占位符、单复数和按钮宽度。使用 `scripts/build-app.sh` 将资源放在主包再签名。测试可用独立试用环境分别指定 `-AppleLanguages '(en)'` 和 `-AppleLanguages '(zh-Hans)'`，不修改全局偏好。

## 改动时要保留的行为

- **输入**　⌥⌘C 使用本次复制产生的新剪贴板内容。不要用辅助功能读出的选文比对正文。保留对未更新、敏感标记、明确来源冲突和失焦的保护。⌥⌘V 要能返回外部应用和本应用的表单输入位置。一次确认只插入一次，不额外发送回车。
- **历史**　重复复制更新排序并保留首次创建时间和事件。模板的应用与网址来自同一次复制。清空操作区分全部与当前筛选的所有页，执行前核对范围内记录是否变化。笔记保存冲突要保留本地草稿。
- **截图和录屏**　区分 AppKit 屏幕坐标、捕获坐标和像素。覆盖负原点、竖屏、上下排列和不同缩放。普通框选使用冻结帧，按住空格键使用实时窗口。框选前的「上次选区」只恢复范围，全局「截取上次区域」直接复制并保存。资料库、缩略图与转入窗口的选区各自独立编辑，保存时保留原记录版本检查。转录屏时继承目标，排除边框和控制条。停止后确认视频属于本次录制，再登记到资料库。
- **贴窗**　区分原件、贴窗实例和临时显示状态。多实例可以共享底图，各自保存标注和布局。删除历史不关闭贴窗。自动运动和显示器暂时离线引起的位置变化不能覆盖原布局。笔记允许勾选任务，普通文字保持原内容。
- **存储**　文字与图片卷分离。图片离线时保留可检索的主库信息。不要按年限、数量或容量自动删除历史。修改引用、清理或迁移逻辑时验证共享原件、离线卷、失败恢复和备份独立性。用独立目录测试恢复，不能覆盖日常库。
- **后续操作**　资料库侧栏入口在存储管理上方。`FollowUpLibrary` 左侧选择、右侧编辑，`FollowUpEditor` 随工作区保留草稿并在切换操作和退出时校验未保存的修改。通过 `FollowUpCatalog` 管理跨类型排序，按类型和稳定 ID 保存工具栏与快捷键配置。复用 `FollowUpButtons`，显示类型图标和名称。执行前核对操作定义，脚本只处理文字，文件路径需明确选择。
- **操作参数**　`ActionParameter` 共用定义和校验，`ParameterEditorButton` 编辑定义，`ParameterFields` 只改本次值。单个下拉选项走工具栏菜单，多参数走气泡或编辑器。AI 单次展开 `{{param.key}}`，提交时固定参数和输入快照。脚本通过子进程传入 `params.key`，不得拼接为源码。保留无参数脚本的单参数调用约定。回归用例见 `ActionParameterTests.swift`。
- **AI 与脚本**　用户主动调用 AI 直接提交并自动留存，各入口不弹发送确认。切换模型只更新选择。保留服务地址校验、钥匙串隔离和重试快照。两类快捷操作共用 `TextTipPanel`。脚本只在用户明确选择或按下绑定快捷键后运行，关闭气泡时取消任务，展开时复用原任务和结果。脚本工作进程必须在创建应用、打开资料库和注册监听之前分流，保留运行时间、内存和输出限制。日志不要打印正文、密钥或用户网址。
- **原生界面**　复用系统玻璃、共用工具栏和气泡。避免在同一层重复叠加材质。检查键盘导航、焦点归还、减少透明度与减少动态效果。浮窗点击外部应收起工具栏，关闭贴窗要有独立入口。

## 验证

开发过程中按改动范围和风险选择验证方式。同一轮迭代可以多次交付试用包，无需每次都跑全量测试。

| 改动范围 | 验证方式 |
| --- | --- |
| 仅修改文档 | 核对内容、链接和差异，运行 `git diff --check` |
| 仅调整 UI 外观 | 编译并查看受影响的界面，检查相关交互状态。需要用户确认的视觉细节，等确认后再考虑补充回归测试 |
| 单个功能或缺陷修复 | 复现问题，运行覆盖该功能和相关边界的测试 |
| 共用组件或跨模块改动 | 沿调用链检查受影响的模块，运行相关测试并验证模块间的衔接 |

一批功能完成、准备集中验收时，运行一次全量测试 `swift test -j 6`。发布前确认候选版本已通过全量测试，并完成实机验收和签名检查。同一版本已有全量结果时可直接复用。

在项目根目录按需选择下列命令。若发现影响超出预期，再扩大验证范围。

```sh
swift test --package-path Packages/AndThenCore
swift test --filter 'LocalizationTests|SharedClipboardHistoryContract'
swift test --filter BrowserCopyBoundaryTests
swift test --filter 'ScriptTipTests|AITip|AITextTip'
swift test --filter RecordingSelectionTests
swift test --filter PinWindowLifecycleTests
swift test --filter ArchivePreviewTests
```

根目录的测试不自动运行依赖包自己的测试。两边的合成样本见 [Fixtures](Packages/AndThenCore/Tests/AndThenCoreTests/Fixtures)。`parameters.json` 比较取值和错误，`windowsError` 标注保留字差异，`history.json` 覆盖重复复制、来源与跨页删除复核。`confirmation.json` 用于截图确认策略，其他平台需在其编辑器接入相同语义后再验证。`Tests/Compatibility/SharedContract.cs` 是独立 .NET 原型的可选 xUnit 测试。若持有该原型，在隔离副本中把测试文件加入 `Core.Tests`，将 `ANDTHEN_FIXTURES` 指向样本目录绝对路径，运行 `dotnet test --filter FullyQualifiedName~SharedContract`。两端资料库格式独立，禁止共用目录。macOS 构建和测试不依赖 .NET。

测试使用临时资料库、独立剪贴板和合成数据。图片样本由 `Tests/AndThenTests/SampleImages.swift` 生成。归档回归要实际覆盖多卷、重复图片、分页、离线检索和重新接回。

- 临时根目录可用 `TemporaryRootTestCase`，需要已建好的独立目录时用 `makeTestDirectory()`。资料库、剪贴板和贴窗的公共准备逻辑见 `Tests/AndThenTests/TestFixtures.swift`。
- 等待异步状态时用 `try await waitUntil { ... }`，默认超时 5 秒。验证超时、动画或延迟回调时保留必要的时间窗口。每个边界场景保留可单独执行的测试入口。
- 默认二维码测试在全部四种导出尺寸验证满载数据，部分短文本只在 512 像素验证。改动二维码生成、识别或导出时，运行 `ANDTHEN_TEST_QR_MATRIX=1 swift test --filter 'QRCodeOutputTests|QRGenerationTests|QRPresentationTests'` 复查全部尺寸组合。

下列测试需要额外环境。仅在允许显示测试窗口、录制测试内容或访问本机模型时开启对应开关。默认测试通过不能代替这些验证。

```sh
ANDTHEN_TEST_OLLAMA=1 swift test --filter OllamaTests
ANDTHEN_TEST_VISIBLE_PANELS=1 swift test --filter FloatingGlassTests
# 集中验收时按需运行带额外环境的全量测试
ANDTHEN_TEST_VISIBLE_PANELS=1 ANDTHEN_TEST_OLLAMA=1 ANDTHEN_TEST_QR_MATRIX=1 swift test -c release -j 6
```

Ollama 测试使用本机 `127.0.0.1:11434` 已安装的 `qwen3.5:0.8b`，无需真实服务密钥。可见窗口测试需要图形会话，实际录制测试还需要屏幕录制许可。未开启对应开关时，依赖这些环境的用例会报告跳过。报告中区分自动测试、实机验证和未覆盖的情形。

视觉验收辅助方法集中在 `Tests/AndThenTests/VisualTestSupport.swift`。默认不保存截图，像素和布局断言仍会执行。需要查看渲染结果时，将 `ANDTHEN_SNAPSHOT_DIR` 指向已创建的临时目录。

### 手工回归

1. 用无敏感信息的浏览器选文触发 ⌥⌘C。在外部输入框和 AndThen「添加服务」名称框各用 ⌥⌘V 确认一次，检查内容、次数和焦点。
2. 在另一块屏幕上分别吸附和实时截取非前台窗口，检查来源应用、即时复制、缩略图、窗口化编辑和标注重开。
3. 在横竖屏接缝附近从框选转入静音录制，在计时条停止并回放。核对范围、控制条排除和光标开关。双音轨同步需要单独实测。
4. 用本机模型翻译测试文字，从气泡展开追问，重开同一对话。将同一内容贴出两次，删除测试历史后核对贴窗独立存续。
5. 在临时库测试笔记勾选、窄窗口空列表和取消选择。改动归档时另用独立测试目录完成备份、断开图片卷、重新接回和恢复。

### 打包与交付

版本和构建号在 `Resources/Info.plist`。保持部署目标、应用标识及 AVKit 链接检查一致。验证包放在新目录，避免替换运行中的应用或结束临时试用。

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

使用 `git archive` 从已核对的提交导出源码。应包含 Swift 包、资源清单、构建脚本、测试、提交钩子、根目录说明和 MIT 许可证。解压到空目录，检查 `LICENSE`、说明链接以及构建脚本和钩子的执行权限。

### GitHub 自动发布

[Release macOS](.github/workflows/release.yml) 使用 GitHub 托管的 [xcode-27 镜像](https://github.com/actions/runner-images/blob/main/images/macos/xcode-27-arm64-Readme.md)。本地普通构建保留原签名设置。发布包使用同一个独立自签名身份，最低系统版本以 `Resources/Info.plist` 为准。

1. 发布前在本机完成两套默认测试，CI 不运行测试。核对应用版本、递增的构建号和 README，检查目标提交已进入 `main`。先在 Actions 里从 `main` 手动运行工作流可试打包，下载 `signed-macos` 验收。手动运行只生成保留 7 天的构件。
2. 仅在获得发布授权后推送指定标签。`scripts/release-version.sh v0.1.0-rc.2` 可在本地校验。版本须与 `CFBundleShortVersionString` 一致，`vX.Y.Z` 发布正式版，`-alpha.N`、`-beta.N` 和 `-rc.N` 生成预发布版。普通分支提交不发布。
3. 工作流检查版本与源码，构建双架构应用，在临时钥匙串签名，核对压缩包解压后两个架构的证书，再由单独的发布任务复查标签提交和文件摘要。检查 GitHub Release 的版本、预发布标记、ZIP 和 SHA-256 文件。已发布标签不移动，修复后递增版本或候选编号。可见窗口和录制等实机验收仍需单独进行。

**签名初始化与轮换**　日常发布不创建证书。新仓库先在 GitHub 建立 `release` Environment，部署来源限制为 `main` 分支和 `v*.*.*` 标签。只给可信维护者发布标签和修改工作流的权限。在仓库外使用 `scripts/create-release-certificate.sh /absolute/path/AndThen.p12` 创建加密备份，密码另存。把输出的 SHA-256 去掉冒号并转成小写，单独一行写入 `.github/release-certificate.sha256`。用 `gh secret set ANDTHEN_P12_PASSWORD --env release` 交互输入密码，再用 `/usr/bin/base64 -i /absolute/path/AndThen.p12 | gh secret set ANDTHEN_P12_BASE64 --env release` 保存证书。操作前确认 gh 指向正确的仓库。只提交公开指纹，禁止在日志、仓库或构件里存放私钥、密码和钥匙串。轮换会改变签名身份，需告知用户可能要重新授权。
