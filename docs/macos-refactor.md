# DeskNote macOS 原生重构 · 2026-12-26

**当前可试用一个隔离的图文编辑窗口。** 正式 macOS 客户端仍走旧入口。在 macOS 26 上验证输入法、附件回填、撤销、保存重开和关窗释放后，再决定是否把这套编辑方式扩展到主窗口。没有发布新版本，也没有生成新版安装包。

## 在 Mac 上复测

使用有图形会话的 macOS 26+ 隔离账户、稳定版 Rust、对应 SDK、Git 和 Python 3.9+。需要带有历史和原版标签的完整仓库。在仓库根目录运行以下命令。请先完全退出其他 DeskNote 进程，包括菜单栏后台进程。

```sh
export MACOSX_DEPLOYMENT_TARGET=26.0
python3 -B scripts/check_native.py --smoke
```

该命令使用临时目录，运行工作空间测试、原版源码对照、合成数据和依赖检查。最后让原生 NSTextView 处理组合文字，检查 PDF 是否等待提交，以及两次撤销能否恢复原文。再以两个不相邻的选区选中表情、组合字符、图片和文件，检查复制顺序、删除和一次撤销。自动检查不修改系统剪贴板。

同一进程内连续创建和关闭三个实验窗口，每轮排空自动释放池，检查窗口、文本视图、文本存储和委托的弱引用。若两秒后还有存活对象，检查会报告轮次及对象名。此时应在 Instruments 中检查持有关系，单次超时不足以认定泄漏。这些程序化检查仍需在 Mac 上执行。中文候选、焦点、导入中关窗和可见窗口的实际释放还需手动验证。

另建一套可保留的手动试用副本。以下命令会打印目录名，后续重开时复用同一个路径。

```sh
LAB=$(mktemp -d "$HOME/DeskNote-test.XXXXXXXX")
echo "$LAB"
python3 -B scripts/baseline/replay.py create "$LAB/replay"
cargo run --locked -p desknote-macos --bin desknote-editor-lab -- "$LAB/replay"
```

1. 首次启动读取合成文档 `replay/notes/T02.html` 和所需缓存，建立 `replay-macos-lab/notes/T02.html` 与独立的 `replay-macos-lab/data/`。后续启动读取实验副本。出现未知目录、坏索引或文件已被其他进程更改时，程序拒绝覆盖。
2. 将光标放在文末，按 **⇧⌘I** 导入样例 PDF。实验程序为复现异步回调故意等待四秒。立即点到第一段粗体 A 后，用中文输入法输入「北京」，保持候选框开启直到导入完成。确认候选框、插入位置、粗体和附件顺序，另试取消输入。
3. 试选中表情、组合字符、换行、图片和文件。用系统多选追加不连续选区。试 **⌘C**、删除、**⌘Z**、**⇧⌘Z**，并在导入期间撤销。共享逻辑会合并重叠范围。检查内容只出现一次，撤销后无失效占位。
4. 按 **⌘S** 保存，关闭后再次运行同一条 Cargo 命令。导入中保存会提示稍后重试。检查重开后的正文、样式、图片、文件与附件索引，并运行 `python3 -B scripts/baseline/replay.py verify "$LAB/replay"` 复核原始样例没有被改写。
5. 在同一目录运行 `python3 -B scripts/compat/check.py "$LAB/replay-macos-lab/notes/T02.html"`，用原版读取逻辑核对实验结果。另用旧应用验证时，把实验副本的 HTML、data 中的索引和缓存一起复制到独立测试账户，保留相对关系并核对文件解析。原版单实例端口为 37761。不要替换日常安装或数据。

手动复制会写系统剪贴板，仅使用合成数据。实验窗口支持本次会话复制的图文回贴。外部粘贴限纯文本。尚无完整的媒体文件投递，含媒体时拒绝剪切。大图缩略图在载入和重绘文档时同步读取。当前窗口没有正式主窗、托盘、热键和其他后台能力，不能拿它评估 30% 内存目标。

## 进度与证据

| 阶段 | 已有结果 | 尚需验证 |
| --- | --- | --- |
| 0 · 原版基线 | 标签源码、原版发布包哈希、五组历史截图、82 个测试定位、T01–T10 数据和备份、测量工具 | 旧应用实际启动、Windows 操作与差异、Mac 签名、权限、显示缩放、单窗和关窗后台各五轮读数 |
| 1 · 共享逻辑 | 两个入口调用同一个核心。原版解析器、新核心和现有编辑适配器对照。保留默认启动方式、产品版本和平台构建脚本 | Mac 和 Windows 原版及改造后的宿主构建、启动与旧应用实际重开 |
| 2 · 独立编辑 | Rust 与 objc2 的 NSApplication、NSWindow、滚动区、NSTextView、NSTextAttachment 和 PDF 后台导入。隔离副本保存与重开 | AppKit 原生自动检查、中文候选、焦点、原生多选手势、关窗释放、双向实机重开 |
| 3–6 | 保留默认入口，未把实验窗口接入正式客户端 | 主窗与多窗、查看标注、总览、剪贴投递、系统设置、视觉、切换和双端验收 |

[39 项验收表](baseline/README.md) 中 QA-01 至 QA-04 只有部分自动化证据，其他项目仅有原版参照或单项规则测试。尚无整项实机通过结论。[原测试索引](baseline/v0.6.13-tests.tsv) 的 source 和 line 对应原版，current_source 给出迁移后位置。82 个测试名均能唯一定位，测试名核对不代表已运行全部平台测试。

### 本次环境与版本

- 分支 `refactor/macos-appkit`，基于干净的 `master` 提交 `39e0a6c64776684be5445c4666d5fb12a7e25300`。它比 `v0.6.13` 的 `2f0f6d4c4451165996bfadacb9e0f536a9503641` 只多 README 变动。原版另存为独立工作树。仓库无 AGENTS.md。
- Linux x86_64，Rust 1.101.0、Cargo 1.101.0。无 Xcode、Apple SDK、AppKit 运行环境或 Windows 桌面。未测签名与公证。工具链目标为 aarch64-apple-darwin、x86_64-apple-darwin 和 x86_64-pc-windows-msvc。
- 本地提交按阶段保留。原版记录和样例为 `f7df319`、`32991fb`，共享核心、适配与迁移保护为 `1b8f23c`、`3a22cf8`、`c15c07a`，原生实验为 `b36c61a`，扩展验证和手动工作流为 `d05de95`、`e52818c`。使用 `git log --oneline 39e0a6c..HEAD` 查看完整记录。

### 验证结果

| 检查 | 实际结果 |
| --- | --- |
| 原版 Cargo 元数据与目标检查 | `cargo metadata --format-version 1 --no-deps --locked` 成功。原版 Apple Silicon 和 Windows x64 的 `cargo check --tests --locked --target …` 均退出 0。 |
| 原版 Linux 测试与发布构建 | `cargo test --locked` 和 `cargo build --release --locked` 均以 101 退出。原版 rfd 没有启用 Linux 后端。原有应用只支持 Mac 和 Windows。 |
| `python3 -B scripts/check_native.py` | 退出 0。核心 46 项、实验编辑与文件逻辑 11 项、旧源码抽取测试 20 项和编辑桥接 1 项、Python 样例 6 项与测量工具 9 项通过。旧源码测试与迁移后的测试有重叠。Linux 上桌面启动器的零项测试不计入。 |
| 数据对照 | 249 个文件与 ZIP 校验通过。219 个合成 HTML 文件及 4 个边界样例在新旧解析器间对照一致。另读两套配置、链接与离线引用，生成六张 3000×2000 原图的缩略图，2048 段长文连续编辑 105 次后完成 100 次撤销与重做。 |
| 跨目标检查 | 根包在两个 Mac 目标和 Windows x64、实验包在两个 Mac 目标均通过 `cargo check --locked --all-targets`。实验包另通过 Apple Silicon 的 Release 配置检查。检查未链接、启动应用或执行 Windows 资源编译。 |
| 依赖与格式 | 独立实验包和核心在两个 Mac 目标的普通与构建依赖中均无 egui、egui_richedit、eframe、winit、wgpu。两个新包的 `cargo fmt --check` 通过。根包仍包含旧渲染依赖。 |

跨目标检查可在已安装三个目标的 Linux 环境中运行 `python3 -B scripts/check_native.py --cross`。新增的 [手动检查工作流](../.github/workflows/native-check.yml) 只测试和构建，不签名和发布。本次没有推送或触发工作流。

### 代码边界

- `desknote-native → src/desktop.rs → desknote-core` 保留 Windows 与原 Mac 客户端。Windows 没有拆成单独包，避免在切换前复制旧桌面实现。两个入口的版本均继承工作空间的 0.6.13。
- `desknote-macos → desknote-core` 为单独实验。主线程处理 AppKit 的选区和组合文字，核心保管提交后的文档与唯一撤销记录。任务以窗口、文档和序号区分。回调只修改仍存在的占位，已关闭窗口不接收任务结果。
- Windows 共用改动包括文档编辑适配、附件、标注、剪贴历史、设置键、快捷键、版本比较和粘贴后删除。平台控件与 Win32 调用保留。设置文件无法解析时停止写入，附件索引按最新文件合并并原子写入。迁移先验证目标、保存配置，再清理可移除的旧缓存并刷新其他便笺的路径。需在 Windows 验证正常与失败两条路径。

## 原版留存与回退

[官方 v0.6.13 发布页](https://github.com/TIANRC2/desknote-native/releases/tag/v0.6.13) 的两个原始 ZIP 已分别核对 GitHub 发布摘要、ZIP 完整性与可执行文件架构。Mac 包含 com.desknote.app、DesknoteNative、0.6.13、最低系统 26.0。哈希核对不证明 Apple 的签名验证或公证状态。

| 旧包 | 架构 | SHA-256 |
| --- | --- | --- |
| Desknote_Native_0.6.13_macOS.zip | arm64 | `e5e5ae3e806d71a6ed014d1e77889ef975b966c2bc8f2b1dee1f4c56a49bd6d5` |
| Desknote_Native_0.6.13_x64-portable.zip | x86-64 | `ef88db6b3c84b73d26ff745314dffbc157bddcd35013f1ca78c4dc8a7a381566` |

按[测量说明](../scripts/measure/README.md)在同机、同签名条件下构建对照。原始发布包用于回退。旧版与完整新版的两组 physical footprint 均未采样，不计算降幅。保留[隔离样例](../scripts/baseline/README.md)和实验副本，在确认新版完全退出后，另存所有新写文件，再用旧版打开副本。遇到内容或引用不一致时保留两套文件，停止切换。
