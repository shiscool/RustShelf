# RustShelf 桌面收纳格

基于 Rust + 原生 Win32 / GDI+ / OLE 打造的轻量级 Windows x64 独立桌面收纳格程序，专为适配 [WinRust](https://github.com/HuhDept/WinRust)（`rs-desktop`）与原生 Windows Explorer 桌面而设计。单文件零外部依赖，双击即用。

## 特性

- **清透玻璃美学**：`UpdateLayeredWindow` 逐像素 Alpha 渲染，圆角玻璃面板 + 多 sheet 标签页栏 + 浅色/深色玻璃主题 + 15%–80% 透明度切换。
- **WinRust 与原生桌面双兼容**：自动识别 WinRust `Progman`（`rs-desktop`）与原生 Explorer 桌面；采用无闪烁 Z-Order 桌面层管理，点击不会遮挡应用窗口，桌面重启后自动恢复。
- **丝滑原生 OLE 拖拽**：支持实时悬停发光提示、拖动到标签页自动切换 sheet、直接拖入格内子文件夹、按住 `Ctrl` 复制；适配 WinRust 内核目录监听，连续快速拖入/拖出无刷新卡顿。
- **真实收纳 & 文件夹映射双模式**：
  - **普通收纳格**：拖入文件实际移入 `%LOCALAPPDATA%\DesktopFrames\storage\`，桌面图标同步消失；拖出到桌面、右键「移出到桌面」、删除 sheet 或解散格子时自动安全移回桌面（重名自动编号不覆盖）。
  - **文件夹映射**：任意 sheet 可通过现代 Windows 文件夹选择器实时镜像本地目录，解除映射或解散格子时绝不改动原文件夹文件。
- **现代圆角阴影右键菜单**：自绘圆角卡片菜单（支持图标视图/列表视图、4 档图标大小、按名称/日期/大小排序），双击标签页可直接行内重命名；拖动移动与四边/四角缩放均支持边缘吸附。

## 构建与运行

需要 Windows MSVC Rust 工具链：

```powershell
cargo test --locked
cargo build --release --locked
```

编译产物位于 `target\release\desktop-frames.exe`（可重命名为 `RustShelf.exe` 直接运行）。

## 数据目录

- 布局配置：`%LOCALAPPDATA%\DesktopFrames\fences.tsv`
- 外观偏好：`%LOCALAPPDATA%\DesktopFrames\prefs.ini`
- 收纳目录：`%LOCALAPPDATA%\DesktopFrames\storage\`
