# RustShelf

轻量级 Windows x64 桌面收纳格工具，适配 [WinRust](https://github.com/HuhDept/WinRust) 与原生 Windows 桌面，单文件双击即用。

## 使用

前往 [Releases](https://github.com/shiscool/RustShelf/releases/latest) 下载最新压缩包解压，双击 `RustShelf.exe` 即可运行（后续有新版本时可在托盘内直接一键更新）。

- 拖入桌面文件即可收纳，拖出到桌面或解散格子时自动安全移回桌面。
- 支持多 sheet 标签页（双击重命名）、文件夹实时映射、图标/列表视图、4 档图标大小与多种排序。
- 支持浅色 / 深色玻璃主题、透明度调节、移动与缩放边缘吸附、开机自启（托盘右键菜单）。

## 构建

```powershell
cargo test
cargo build --release
```

编译产物：`target\release\RustShelf.exe`
