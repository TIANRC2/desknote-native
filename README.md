<p align="center">
  <img src="assets/icons/icon.png" alt="Desknote icon" width="96" />
</p>

# Desknote Native

面向 Windows 与 macOS 的轻量内容暂存便笺：把说明文字、截图和文件整理在一篇便笺里，选好后一次复制，再投进聊天窗口、工单或 harness。目标窗口只需要一个输入框，不必在里面存草稿。

Desknote Native 是 Desknote 的 Rust + egui 原生重写版：界面由 egui 直接绘制（Windows 用 OpenGL，macOS 用 wgpu/Metal），不再依赖 WebView2，整个应用是单进程；沿用原版保存的 HTML 便笺、附件缓存与 `settings.json`，已有便笺可以直接打开。

[![版本](https://img.shields.io/badge/version-0.6.14-blue.svg)](Cargo.toml)
[![平台](https://img.shields.io/badge/platform-Windows%20%7C%20macOS-0078D6.svg)](#运行要求)
[![技术栈](https://img.shields.io/badge/stack-Rust%20%7C%20egui-888.svg)](#开发与构建)

<img src="docs/screenshots/editor.png" alt="便笺里混排的文字、截图和附件" width="560" />

## 为什么用原生版

- **单进程、低内存**：普通便笺单窗口 Working Set 约 79 MB，原 Tauri/WebView2 版需要 7 个进程、300 MB 以上。
- **数据兼容**：与原版共用应用数据目录（Windows `%LOCALAPPDATA%\com.desknote.app`，macOS `~/Library/Application Support/com.desknote.app`）下的设置、附件缓存和 `attachments.json`；附件按内容哈希复用，Tiptap HTML 片段原样读写。
- **功能对齐**：多窗口便笺、富文本编辑、图片查看与标注、全部便笺总览、托盘常驻、全局热键、剪贴板历史与剪贴栏、自动添加与用后即移除均已迁移。
- **单文件运行**：便携版只有一个可执行文件，不依赖 WebView2 或其他运行时。

## 快速开始

1. Windows：从 [Releases](https://github.com/TIANRC2/desknote-native/releases) 下载 `Desknote_Native_0.6.14_x64-setup.exe`（默认安装到 `%LOCALAPPDATA%\Programs\Desknote Native`）或 `Desknote_Native_0.6.14_x64-portable.zip` 便携版。
2. macOS：下载 `Desknote_Native_0.6.14_macOS.zip`，解压后把 `Desknote Native.app` 拖进「应用程序」；应用未公证，首次打开需右键 → 打开，并按[运行要求](#运行要求)授予辅助功能与输入监控。
3. 打开 Desknote Native，在设置里按需开启「截图自动添加」「文字自动添加」「文件自动添加」。
4. 在别的应用里截图或复制内容，会自动进入最近打开的便笺；也可以在编辑区直接输入，或拖入图片、日志、PDF、表格等文件。
5. 在便笺里复核、整理；框选要发送的内容按 `Ctrl+C`，一次复制文字、图片和附件，再用全局粘贴热键投给当前窗口，或打开剪贴栏选择最近 5 条。
6. 按 `Ctrl+S` 保存为本地 HTML 便笺；关闭窗口默认后台运行到托盘。也可以从命令行打开指定便笺：`DesknoteNative.exe path\to\note.html`（macOS 用 `open -n -a "Desknote Native.app" --args path/to/note.html`）。

## 功能

### 便笺与编辑

- 同一进程内可同时打开多个便笺窗口（工具栏「新窗口」或 `Ctrl+N`）；标题即文件名，双击标题可重命名，未保存修改有确认提示。
- 富文本编辑：跨段落选区、输入法与预编辑、撤销/重做、工具栏粗体/斜体/下划线/删除线、查找栏（`Ctrl+F`）、缩放、收纳窗口（`Ctrl+Shift+M`）、删除便笺、编辑器右键菜单。
- 兼容现有 Tiptap HTML：段落、`<strong>`/`<em>`/`<u>`/`<s>`、`<br>`、`attachment://` 图片、`.note-file` 附件节点与旧 `data:image/...` 内联图片。
- 图片与附件：拖入文件或 `Ctrl+V` 粘贴剪贴板图片，按内容哈希导入缓存；正文显示 200×128 缩略图或文件名卡片。附件可「单独保存」到缓存（默认，上限 1 GB），或「引用原文件」直接使用原路径（登记 `link-*`）。附件卡片右键可打开、在资源管理器中显示或复制路径。
- 图片查看器：滚轮缩放、拖动平移、双击重置、`←`/`→` 切换图片；标注工具包括画笔（可调粗细）、荧光笔、橡皮擦、矩形、椭圆、箭头、文字与颜色选择，支持撤销/重做/清空。保存时把标注烘焙进 PNG 并导入缓存、更新便笺引用（可撤销），也可直接复制图片。

<img src="docs/screenshots/annotate.png" alt="图片查看器与标注工具栏" width="560" />

### 剪贴板与投递

- 一次复制多格式：`Ctrl+C`/`Ctrl+X` 同时写入 `CF_HDROP`（按选区顺序导出的文件路径）、`CF_HTML`（图片引用改为临时文件）和 `CF_UNICODETEXT`；`Ctrl+V` 优先读取剪贴板 HTML 保留格式。
- 在便笺里复制时把最近 5 条记入内存历史；全局热键（默认 `Ctrl+Alt+Shift+V` 粘贴、`B` 剪贴栏、`N` 显示便笺，macOS 显示为 `⌘/⌥/⇧`，可在「更多 → 快捷键」中重录）：粘贴键把最新一条投递给前台窗口，有图片或附件时先投文件列表再投文字；目标是便笺自身时直接插入光标处。
- 剪贴栏面板：置顶、不进任务栏、尽量不抢焦点，贴着输入光标或鼠标弹出并在屏幕边缘翻转；列出最近 5 条历史（预览、相对时间、图片/文件数量），支持清空、标题栏拖动、点击外部自动收起；点击条目投递给呼出前的窗口，目标失效时退回系统剪贴板。

<img src="docs/screenshots/clipboard.png" alt="剪贴栏：最近 5 条剪贴板历史" width="200" />
- 自动添加：后台轮询剪贴板，外部复制的截图、文字和文件按设置自动添加到最近便笺的当前光标处（保留原有各自独立成段的换行规则；便笺关闭后重开为新便笺时落在末尾）；便笺自身复制不会回灌，连续复制相同内容只加一次；误复制时按全局热键 `Ctrl+Alt+Shift+Z` 撤回最近一次自动添加（按自动条目标记整段移除，手动输入或粘贴的内容保留；右下角提示清除结果，没有新复制时连按只提示「已清除」、不会误删更早的自动条目）。
- 用后即移除：检测到非注入的 `Ctrl+V` 后，按本次复制的剪贴板序列 / 内容指纹移除对应自动添加条目（整段移除时空段落一并删除）；同一内容过一段时间再次复制时，已保存的条目转为普通内容，不再被后续粘贴删除；刚消费的内容 3 秒内不补加。
- 粘贴后删除原文：开启后，外部 `Ctrl+V` 且剪贴板仍是本应用写入内容时，按文档未变更校验删除便笺原选区。

### 总览、托盘与设置

- 全部便笺总览（`Ctrl+Shift+O` 或托盘菜单）：扫描保存目录中的 HTML 便笺，按创建时间显示标题、正文预览、时间和首图缩略图；支持搜索、刷新、打开（已打开则聚焦）、资源管理器定位、默认应用打开和确认删除；选择模式支持点击、`Ctrl` 多选、拖动框选与批量删除。

<img src="docs/screenshots/overview.png" alt="全部便笺总览" width="720" />

<img src="docs/screenshots/overview-select.png" alt="总览选择模式与批量删除" width="720" />
- 系统托盘：左键打开便笺，右键菜单提供「打开便笺」「新建便笺」「全部便笺」「退出」；关闭主窗口可选择后台运行（默认）或退出，托盘创建失败时自动退回直接退出；关闭到后台后再打开会换成全新便笺，后台期间自动添加的内容进入该新便笺。
- 系统集成：开机自启写入 HKCU Run（`--autostart` 启动时隐藏到托盘）；本地端口单实例，第二次启动会唤起已有实例或打开传入的便笺。
- 设置页：浅色 / 深色 / 跟随系统的主题切换、新便笺默认保存目录、自动添加开关、粘贴后删除原文、关闭到后台运行、开机自启、收纳后置顶、附件保存方式、附件缓存位置迁移与恢复默认、「立即清理」无引用缓存（保留当前文档与历史引用，删除超过 5 分钟的无引用文件）、版本号。

## 快捷键

| 快捷键                                        | 作用                                        |
| ------------------------------------------ | ----------------------------------------- |
| `Ctrl+S` / `Ctrl+O`                        | 保存 / 打开 HTML 便笺                           |
| `Ctrl+N`                                   | 新建便笺窗口                                    |
| `Ctrl+Shift+O`                             | 打开全部便笺总览                                  |
| `Ctrl+F`                                   | 查找；`Enter` 下一个，`Shift+Enter` 上一个，`Esc` 关闭 |
| `Ctrl+Shift+M`                             | 收纳 / 展开窗口                                 |
| `Ctrl+C` / `Ctrl+X` / `Ctrl+V` / `Ctrl+A`  | 复制 / 剪切 / 粘贴 / 全选                         |
| `Ctrl+B` / `Ctrl+I` / `Ctrl+U`             | 加粗 / 斜体 / 下划线                             |
| `Ctrl+Z` / `Ctrl+Shift+Z`                 | 撤销 / 重做                                   |
| `Ctrl+=` / `Ctrl+-` / `Ctrl+0` / `Ctrl+滚轮` | 放大 / 缩小 / 恢复 100% / 缩放                    |
| `Ctrl+Alt+Shift+V`                         | 把最近一条复制投递给当前窗口                            |
| `Ctrl+Alt+Shift+B`                         | 打开 / 关闭剪贴栏                                |
| `Ctrl+Alt+Shift+N`                         | 显示便笺窗口（后台运行时唤回）                           |
| `Ctrl+Alt+Shift+Z`                         | 撤回最近一次自动添加的内容（只删自动添加的部分，不动手动输入/粘贴的内容） |
| `←` / `→` / `Esc`（图片查看器）                   | 上一张 / 下一张 / 关闭                            |

表中便笺快捷键（新建、打开、保存、总览、查找、收纳、缩放、撤销/重做、剪切/复制/粘贴、全选）和四个全局热键都在顶部「更多 → 快捷键」面板中点击录制；录制时全局热键临时暂停，`Esc` 取消。

## 运行要求

- **Windows 10/11 x64**：剪贴板多格式、全局热键、托盘与单实例均直接使用 Win32 API。
- **macOS 26+**（Tahoe；Releases 只提供 Apple Silicon 包，Intel 需从源码构建）：顶部工具栏与各按钮/开关/分段控件使用 AppKit 原生控件（NSButton/NSSwitch/NSSegmentedControl，macOS 26 自动呈现液态玻璃外观）；剪贴板、全局热键、托盘与单实例通过 AppKit/CoreGraphics（`objc2`）调用。首次使用全局热键投递与「用后即移除」需要在「系统设置 → 隐私与安全性」里授权**辅助功能**与**输入监控**（设置页会显示状态与「去授权」按钮）；未授权时热键投递会退回为复制到剪贴板，自动添加仍可用。
- 无需 WebView2 或其他运行时，其他平台暂不支持。

## 开发与构建

需要 Rust stable 工具链（edition 2024）。

```powershell
cargo run --release
```

运行单元测试：

```powershell
cargo test
```

构建安装包（需要 [NSIS 3](https://nsis.sourceforge.io/) 的 `makensis.exe`，已在 PATH 或替换为完整路径）：

```powershell
cargo build --release
makensis installer.nsi
```

产物在 `target\release\bundle\`：

- `Desknote_Native_0.6.14_x64-setup.exe`：NSIS 安装包，安装到 `%LOCALAPPDATA%\Programs\Desknote Native`，可选开始菜单/桌面快捷方式并带卸载项。
- `Desknote_Native_0.6.14_x64-portable.zip`：便携版（`DesknoteNative.exe` + `README.md`）。

macOS 构建（需要 macOS 26 SDK，无需 Xcode，Command Line Tools 即可）：

```bash
cargo test
bash scripts/bundle_mac.sh
```

产物在 `target/release/bundle/`：

- `Desknote Native.app`：未公证。配置了固定的自签名证书（见下文）时用该证书签名；未配置时退回 ad-hoc，本机自用可直接运行。
- `Desknote_Native_0.6.14_macOS.zip`：压缩的 .app，也是 macOS 应用内更新的下载包。
- 命令行打开便笺可用 `open -n -a "Desknote Native.app" --args path/to/note.html`。
- 固定证书签名时，首次安装后授权一次辅助功能/输入监控，后续自动更新会保留授权；ad-hoc 签名则每次重新编译或自动更新后都要重新授予。分发给他人仍需 Developer ID 签名并公证。

固定自签名证书只需生成一次（证书和私钥不要提交进仓库）：

```bash
openssl req -x509 -newkey rsa:2048 -nodes -days 7300 \
  -keyout desknote.key -out desknote.crt -subj "/CN=Desknote Self Signed" \
  -addext "basicConstraints=critical,CA:FALSE" \
  -addext "keyUsage=critical,digitalSignature" \
  -addext "extendedKeyUsage=critical,codeSigning"
openssl pkcs12 -export -inkey desknote.key -in desknote.crt \
  -name "Desknote Self Signed" -out desknote.p12
```

导出时设置密码；若用 OpenSSL 3 且在 `security import` 时报算法不支持，可加 `-legacy` 重新导出。

- CI：仓库 Secrets 配置 `MACOS_CERT_P12_BASE64`（`base64 -i desknote.p12 | tr -d '\n'`）和 `MACOS_CERT_PASSWORD`（导出 p12 时设的密码）。
- 本机：`export MACOS_CERT_P12_BASE64="$(base64 -i desknote.p12 | tr -d '\n')"`、`export MACOS_CERT_PASSWORD='...'` 后再运行 `bash scripts/bundle_mac.sh`；脚本会调用 `sudo` 把该证书加入系统钥匙串的代码签名信任（需要输入管理员密码），并把临时钥匙串加入签名搜索列表后再恢复。

### 自动更新与发布

应用启动时会在后台请求 `https://github.com/TIANRC2/desknote-native/releases/latest/download/latest.json`；发现新版本后底栏出现更新按钮，设置页「关于」也可手动检查、下载与重启安装。

- 更新包由 minisign 签名校验：仓库 Secrets 需配置 `TAURI_SIGNING_PRIVATE_KEY` 与 `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`，公钥写在 `updater.json`。
- 按清单里的 `platforms` 选包：Windows 用 `windows-x86_64-nsis`，macOS 用 `darwin-aarch64` / `darwin-x86_64`。
- Windows 安装版下载 `Desknote_Native_<version>_x64-setup.exe` 后静默运行 NSIS 安装并重启；便携版不自动安装，会提示前往 Releases 下载。
- macOS 版下载 `Desknote_Native_<version>_macOS.zip`，解压替换 `.app` 后重启；直接 `cargo run` 或未打包成 `.app` 的二进制会提示前往 Releases 下载。

推送 `v*` 标签时，[.github/workflows/release.yml](.github/workflows/release.yml) 会运行测试、构建并签名 Windows 安装包与 macOS zip，汇总生成含全部平台的 `latest.json`，连同安装包、便携版与 macOS zip 一起发布到 GitHub Release。发布新版本：修改 `Cargo.toml` 的 `version`，然后

```bash
git tag v0.6.14
git push origin v0.6.14
```

## 项目结构

- `src/main.rs` — 程序入口、单实例检查、窗口选项。
- `src/app.rs` — 主窗口、工具栏、编辑器交互、设置页、弹窗与图片查看器。
- `src/document.rs` — 便笺 HTML 解析/写回与文档编辑模型。
- `src/attachments.rs` — 附件内容缓存、引用计数、迁移与清理。
- `src/annotate.rs` — 图片标注的绘制与烘焙。
- `src/ui.rs` — 对照 WebView2 版的共用控件、图标与配色。
- `src/overview.rs` — 全部便笺总览窗口。
- `src/clipboard.rs` — 系统剪贴板多格式读写与临时文件。
- `src/history.rs`、`src/panel.rs`、`src/hotkeys.rs` — 剪贴板历史、剪贴栏面板与全局热键。
- `src/autoadd.rs`、`src/deletepaste.rs` — 自动添加、用后即移除与粘贴后删除原文。
- `src/tray.rs`、`src/hud.rs`、`src/instance.rs`、`src/settings.rs`、`src/shortcuts.rs`、`src/theme.rs`、`src/update.rs` — 系统托盘、状态提示、单实例、设置读写、可录制便笺快捷键、深浅色主题与自动更新（`src/update.rs` 负责检查、版本比较、签名校验，下载与安装分别在 `platform/update_win.rs`、`platform/update_mac.rs`）。
- `src/native.rs`、`src/prompt.rs` — macOS 原生 AppKit 控件悬浮层，以及用独立视口显示的确认弹窗（避免收起窗口裁切）。
- `src/platform/` — 平台实现：`*_win.rs`（Win32）与 `*_mac.rs`（AppKit / CoreGraphics / NSPasteboard / 原生控件悬浮层）。

## 实测内存

2026-12-18 在本机复测（release 构建、单进程，不含 WebView2）：

| 场景                      | PWS          | Private | Working Set     |
| ----------------------- | ------------ | ------- | --------------- |
| 空白 / 普通便笺，1 窗口          | ≈ 41 MB      | ≈ 72 MB | ≈ 79 MB         |
| 同进程 3 个便笺窗口             | ≈ 52 MB      | ≈ 99 MB | ≈ 90 MB         |
| 6 张 3000×2000 图片的便笺     | ≈ 45 MB      | ≈ 81 MB | ≈ 82 MB         |
| 原 Tauri/WebView2 版，1 窗口 | ≈ 137–150 MB | —       | 7 个进程，300 MB 以上 |

已做的优化：剪贴栏视口只在显示时创建、隐藏后由 egui 关闭；图片查看器纹理长边上限 2048；便笺切换/关闭时释放缩略图纹理；系统字体通过 mmap 加载。约 41 MB 的基线主要是 OpenGL/驱动上下文、egui 字体图集、托盘与全局热键等固定开销。

macOS 26（arm64）2026-12-21 实测（release 构建、单进程，winit + wgpu/Metal；Physical footprint 取自 `footprint`，RSS 取自 `ps`）：

| 场景 | Physical footprint | RSS | 说明 |
| --- | --- | --- | --- |
| 空白便笺，单窗口打开 | ≈ 161–162 MB | ≈ 122 MiB | 启动后稳定值 |
| 关闭窗口，后台运行 | ≈ 97–101 MB | ≈ 122 MiB | 隐藏窗口后释放约 60 MB 渲染资源（Metal surface/纹理），后台空闲 CPU 0%；托盘、全局热键、剪贴栏与自动添加/剪贴板轮询线程继续工作 |

## 已知限制

- 便笺快捷键录制不支持 Win 键；全局热键录制支持 Win 修饰键，但系统保留的 Win 组合键仍可能被 Windows 拦截。
- 便笺保存为单个 HTML 文件，不是笔记库，没有账号、同步或 Markdown。单独保存的附件依赖本地缓存；移动或重命名便笺后，在应用里重新打开一次以更新索引。
- 多图复制不写位图，只认位图、不认文件列表的老应用拿不到全部图片。
- macOS 版未公证，对外分发会被 Gatekeeper 拦截；正式分发需改用 Developer ID 签名并公证。未配置固定自签名证书时每次自动更新替换 `.app` 后需要到系统设置里重新授予辅助功能与输入监控权限。
