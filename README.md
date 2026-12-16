# Desknote 原生版（egui）

用 Rust + egui 重写的 Desknote 桌面界面，不再依赖 WebView2。当前完成分阶段迁移的第 1、2 阶段：
主窗口、便笺 HTML 读写、富文本编辑，以及图片缩略图/附件卡片与附件导入。

## 运行

```powershell
cd native
cargo run --release
```

单元测试：

```powershell
cargo test
```

## 第 1 阶段已完成

- 原生单窗口（1040×860），系统微软雅黑字体通过 mmap 加载，中文界面与输入法可用。
- 便笺文件读写：打开/保存 `.html`，标题即文件名；新建、未保存修改确认。
- 兼容现有 Tiptap HTML 片段：段落、`<strong>`/`<em>`/`<u>`/`<s>`、`<br>`、
  `attachment://` 图片和 `.note-file` 附件节点，保存时尽量原样写回。
- 富文本编辑：光标/选区跨段落、输入、删除、回车分段、合并、复制粘贴（应用内保留格式）、
  撤销/重做、`Ctrl+B`/`Ctrl+I`/`Ctrl+U`，工具栏切换粗体/斜体/下划线/删除线。
- 第 2 阶段：按 `attachment://` 内容键或 `link-*` 原路径读取附件缓存并解码缩略图（含旧 `data:image/...` 内联图片）；
  正文中按 200×128 缩略图 / 文件名卡片显示；支持拖入文件或图片、`Ctrl+V` 粘贴剪贴板图片，按内容哈希导入缓存与旧版共用。
- 命令行参数可打开指定便笺：`desknote-native.exe path\to\note.html`。

## 实测内存（release，单窗口，单进程）

- 空白便笺：PWS ≈ 40 MB，Private ≈ 70 MB，Working Set ≈ 75 MB。
- 含 1 张图片和 1 个附件卡片：PWS ≈ 54 MB，Private ≈ 101 MB，Working Set ≈ 90 MB。
- 对比原 Tauri/WebView2 安装版单窗口：PWS ≈ 137–150 MB，7 个进程。

## 后续阶段

1. 图片查看器（点击打开、缩放、标注），附件打开/右键菜单/资源管理器定位；附件引用计数写入 `attachments.json` 与 Tauri 版互不清理。
2. 多窗口便笺、剪贴板格式（CF_HDROP/CF_HTML/CF_UNICODETEXT）、复制与全局投递。
3. 剪贴栏、总览窗口、托盘、全局快捷键、设置页与自动添加。
4. 单实例、开机自启、自动更新与安装包发布。
