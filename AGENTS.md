# AndThen 开发约定

只实现用户明确提出的功能。架构由用户决定。按现有职责放置代码，不预建空模块、包装层或备用实现。

## 用户操作原则

- 用户明确发起的操作尽量直接执行。后台自动行为的限制只用于后台自动行为。
- 程序自行处理内部状态变化。不要要求用户理解版本号、任务竞争、快照或配置生命周期。
- 尽量让用户只输入一次。切换页面、收起到托盘、保存失败或系统短暂异常时保留输入。
- 能撤销的操作优先提供撤销。真正不可逆且影响范围较大的操作再考虑确认。
- 故障只影响对应功能。资料库不可用仍能截图，凭据库不可用仍能编辑脚本，自动粘贴不可用仍能复制。
- 实际操作的对象和范围必须与界面展示的一致。删除一条记录只删这一条，修改一个预设只改这一个。去重、引用、缓存和存储方式不能扩大操作范围。

## 设计原则与参考实现

先从调用方设计接口。设想再加一个同类功能，检查是否要改动无关模块。抽象应让调用方少写代码、少懂细节，删掉纯转发。

- 功能模块自己注册行为。能直接传回调，就不绕到 `main.rs` 用命令枚举分发。见[注册处](src/ui/mod.rs)、[快捷键](src/hotkeys.rs)和[托盘](src/platform/mod.rs)。
- 页面组合组件，业务提供数据和回调，组件负责通用交互。见[面板注册](src/ui/panels/mod.rs)、[设置页](src/ui/panels/settings.rs)和[下拉菜单](src/ui/components/dropdown.rs)。
- 同一状态只维护一份，能推导的值直接计算。见[侧栏宽度与动画](src/ui/components/sidebar.rs)。多屏截图由一个[会话](src/ui/capture/session.rs)用桌面坐标维护选区，各[窗口](src/ui/capture.rs)负责接收事件、转换坐标和渲染。
- 处理逻辑直接接收所需数据。截图和独立窗口共用同一套[图片编辑器](src/ui/editor/mod.rs)，编辑器只接收图像，无需知道来源。
- 同类功能只写差异。新增椭圆只需定义[形状路径](src/ui/editor/tools/geometry.rs)并注册[预设](src/ui/editor/tools/preset.rs)。快速马赛克直接复用矩形，只改默认样式。
- 一次操作中需要一起撤销的变化放进同一份快照。[编号工具](src/ui/editor/tools/number.rs)放置编号时同时递增计数，由[编辑器](src/ui/editor/mod.rs)统一管理撤销和重做。
- 关闭主窗口收起到托盘。用户明确选择退出时直接退出，截图、文字输入、后台任务和保存失败都不能否决退出。全局快捷键不得占用应用的退出组合。

## 动手前先查现成能力

先看 Cargo.lock 锁定版本的 GPUI 和 GPUI Kit（gpui-component）的 API、源码和示例。能完整满足交互、外观和平台要求时直接使用。只能部分满足时复用可用部分，只补具体缺口。已有手写代码不构成继续手写的理由。

- 窗口和控件优先用 GPUI 和 GPUI Kit。macOS 保留原生红绿灯，通过 GPUI 定位，间距共用 TRAFFIC_LIGHT_INSET。Windows 保留跨两栏的 TitleBar。托盘等缺失能力才调用平台 API。
- 动画优先用 GPUI Kit 的过渡效果或 GPUI 的 with_animation。需要中途反向时用带稳定 ID 的 with_spring，让框架管理时间、速度、刷新和减少动态效果。联动属性共用一个动画进度。当前侧栏需要自定义收起宽度，Kit 的图标模式固定为 48 pt。
- 多语言沿用 GPUI Kit 使用的 rust-i18n，英文为默认和回退语言。每种语言一个 locales/<语言>.yml，按功能嵌套命名空间，共用文案放 global。通过 t! 取值，不在 Rust 中并排传入中英文或假定只有两种语言。
- 开发时使用 GPUI 的 hot-reload 和匹配版本的 dx。用 scripts/dev.sh 调整渲染，结构或依赖变化时重新编译。不要自己实现文件监听或刷新循环。

## 界面样式与检查

- 优先使用 GPUI Kit 的 `cx.theme()`、间距与圆角。文字用 `.type_style(theme::BODY)` 等完整角色。跨组件样式见 [theme](src/ui/theme.rs)，图片上方的固定色见 [overlay](src/ui/theme/overlay.rs)。组件私有尺寸与布局计算留在组件内，计算与渲染共用尺寸。绘图数据和采样颜色留在业务模块。
- 设置页由 [SettingsPage](src/ui/components/form.rs) 统一排版，说明交给条目渲染。复用[键帽](src/ui/components/keycap.rs)、[侧栏](src/ui/components/sidebar.rs)和[图标按钮](src/ui/components/mod.rs)。固定样式由组件接口约束。其他业务可直接使用 Kit 控件，无需登记文件白名单。
- 修改 UI 后运行 `scripts/check-ui`，需要 Python 3 和 ast-grep CLI，可用 `cargo install ast-grep --locked --version 0.51.4` 安装。新克隆用 `git config core.hooksPath .githooks` 启用暂存区检查。Git 和 [CI](.github/workflows/ui.yml) 独立执行[相同规则](rules/ui.yml)。
- [Codex 钩子](.codex/hooks.json) 需要在受信任项目中通过 `/hooks` 审阅并信任 UserPromptSubmit 和 Stop。钩子按轮次比较同文件同规则的违规数，新增违规最多触发一次纠正。

## 目录与交付

- 除非用户明确要求，否则不得使用 Computer Use 测试，也不得通过辅助功能 API、模拟点击或按键等方式代替用户操作界面。界面与交互由用户自行验收并反馈。默认只做代码修改、编译检查和热重载。

- src/main.rs 负责启动和事件循环，src/ui 放共享界面，src/platform 放系统差异，src/i18n.rs 初始化语言。按实际功能拆分。
- 暂不新增测试。完成改动后按影响范围编译检查。默认始终通过 scripts/dev.sh 运行 AndThen Next 热重载开发版。已有开发进程时复用它，完整重编也由 dx 管理。只有用户明确要求运行独立打包版时才用 scripts/build-app.sh。只替换新版实例，保留用于对比的旧版 AndThen。不要提交本地签名信息。

## macOS 热重载与系统权限

- 用 `scripts/dev.sh` 启动。开发版也使用本地 Apple Development 证书，脚本依次读取 `ANDTHEN_SIGN_IDENTITY` 和未跟踪的 `.andthen-signing-identity`。缺少配置时脚本会回退到未配置开发者签名的模式，验证系统权限前先确认签名。
- 保留 `dx` 完整构建时的自动签名和 Launch Services 启动流程。开发入口通过 `open -W` 打开整个 `AndthenNext.app`，传递 `DIOXUS_*` 环境变量以连接热重载服务。直接运行包内二进制或单独执行 `dx serve` 可能导致系统权限列表不显示新版。
- 普通修改复用现有进程。保留补丁加载后对 `dx` 临时文件的清理，避免破坏签名。排查权限时检查 `app.hitomi.AndThen.Next` 的应用身份、`codesign --verify --strict` 和热重载连接。权限弹窗与界面由用户验收。

## 热更新与完整重编的边界

- **直接热更新**　GPUI 视图布局、样式、动画参数、渲染时创建的交互回调，以及由这些入口调用的计算逻辑。保留应用和现有窗口。
- **热更新后重新触发**　快捷键和托盘注册时由开发版接入 Subsecond。仅修改回调函数体或其调用的业务逻辑时，重新触发对应操作。修改截图采集、窗口创建或会话逻辑时，先退出旧截图再开始新会话。已有窗口的原生属性、已捕获的值和运行中的异步任务不会自动重建。
- **完整重编**　结构体字段或枚举布局、函数签名、闭包捕获布局、依赖或构建特性、编译期资源、初始化和注册列表、原生类注册、签名或打包配置有变化时，先停止新版应用和对应的 dx 服务，再修改并用 `scripts/dev.sh` 重建。避免旧进程加载布局不兼容的补丁。只重新打开现有应用包会丢失尚未编入主程序的补丁。
- **分开验证**　`dx` 的 `Hot-patching` 只说明补丁已生成。查看 GPUI 的 `hot reload connected`、`hot reload applied`、失败或断开日志。macOS 签名开发版的应用日志在 `.build/hot/app.log`。确认行为生效时，由用户触发操作，核对同一进程是否执行了补丁新增的日志，或以用户界面反馈为准。日志不得记录截图内容、剪贴板正文或密钥。
