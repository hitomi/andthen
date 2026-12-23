# AndThen 开发约定

只实现用户明确提出的功能。架构由用户决定。按现有职责放置代码，不预建空模块、包装层或备用实现。

## 设计原则与参考实现

先从调用方设计接口。设想再加一个同类功能，检查是否要改动无关模块。抽象应让调用方少写代码、少懂细节，删掉纯转发。

- 功能模块自己注册行为。能直接传回调，就不绕到 `main.rs` 用命令枚举分发。见[注册处](src/ui/mod.rs)、[快捷键](src/hotkeys.rs)和[托盘](src/platform/mod.rs)。
- 页面组合组件，业务提供数据和回调，组件负责通用交互。见[面板注册](src/ui/panels/mod.rs)、[设置页](src/ui/panels/settings.rs)和[下拉菜单](src/ui/components/dropdown.rs)。
- 同一状态只维护一份，能推导的值直接计算。见[侧栏宽度与动画](src/ui/main_window.rs)。

## 动手前先查现成能力

先看 Cargo.lock 锁定版本的 GPUI 和 GPUI Kit（gpui-component）的 API、源码和示例。能完整满足交互、外观和平台要求时直接使用。只能部分满足时复用可用部分，只补具体缺口。已有手写代码不构成继续手写的理由。

- 窗口和控件优先用 GPUI 和 GPUI Kit。macOS 保留原生红绿灯，通过 GPUI 定位，间距共用 TRAFFIC_LIGHT_INSET。Windows 保留跨两栏的 TitleBar。托盘等缺失能力才调用平台 API。
- 动画优先用 GPUI Kit 的过渡效果或 GPUI 的 with_animation。需要中途反向时用带稳定 ID 的 with_spring，让框架管理时间、速度、刷新和减少动态效果。联动属性共用一个动画进度。当前侧栏需要自定义收起宽度，Kit 的图标模式固定为 48 pt。
- 多语言沿用 GPUI Kit 使用的 rust-i18n，英文为默认和回退语言。每种语言一个 locales/<语言>.yml，按功能嵌套命名空间，共用文案放 global。通过 t! 取值，不在 Rust 中并排传入中英文或假定只有两种语言。
- 开发时使用 GPUI 的 hot-reload 和匹配版本的 dx。用 scripts/dev.sh 调整渲染，结构或依赖变化时重新编译。不要自己实现文件监听或刷新循环。

## 目录与交付

- 除非用户明确要求，否则不得使用 Computer Use 测试，也不得通过辅助功能 API、模拟点击或按键等方式代替用户操作界面。界面与交互由用户自行验收并反馈。默认只做代码修改、编译检查和热重载。

- src/main.rs 负责启动和事件循环，src/ui 放共享界面，src/platform 放系统差异，src/i18n.rs 初始化语言。按实际功能拆分。
- 暂不新增测试。完成改动后按影响范围编译检查。默认始终通过 scripts/dev.sh 运行 AndThen Next 热重载开发版。已有开发进程时复用它，完整重编也由 dx 管理。只有用户明确要求运行开发者签名版时才用 scripts/build-app.sh 签名并切换。只替换新版实例，保留用于对比的旧版 AndThen。不要提交本地签名信息。
