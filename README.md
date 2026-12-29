# RustShelf

轻量级 Windows x64 桌面收纳格工具，适配 [WinRust](https://github.com/HuhDept/WinRust) 与原生 Windows 桌面，单文件双击即用。

## 使用

前往 [Releases](https://github.com/shiscool/RustShelf/releases/latest) 下载最新压缩包解压，双击 `RustShelf.exe` 即可运行（后续有新版本时可在托盘内直接一键更新）。

- 拖入桌面文件即可收纳，拖出到桌面或解散格子时自动安全移回桌面。
- 双击标签页可改名，支持映射文件夹、图标或列表视图和 4 档图标大小。每个标签页分别记住名称、日期、大小或类型排序和升降序。
- 单击收纳格后，方向键选择文件，按住 Shift 可连续选择。F2 重命名单个文件，F5 刷新。选中多个文件后，右键菜单对整组选中文件生效。
- 按住 Ctrl 拖动可复制。也可以使用 Ctrl+C、Ctrl+X、Ctrl+V 和 Delete。
- 在收纳格内按 Ctrl+Z 撤销，按 Ctrl+Y 重做。RustShelf 在本次运行期间保留最近 64 组文件操作，支持复制、移动、重命名和从回收站恢复。已修改的副本、原位置被占用的文件和已清空的回收站项目会跳过。
- 支持浅色 / 深色玻璃主题、透明度调节、移动与缩放边缘吸附、开机自启（托盘右键菜单）。

## 构建

```powershell
cargo test
cargo build --release
```

编译产物：`target\release\RustShelf.exe`
