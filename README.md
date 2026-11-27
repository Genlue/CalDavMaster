# CalDavMaster (v1.0.0)

基于 **Rust + GPUI** 开发的 **Windows 11 专用日程管理桌面软件**，支持标准 **CalDAV 双向同步** 与 **Windows 11 原生桌面通知提醒**。

## 核心特性

- **Windows 11 原生体验**：
  - 采用 GPUI (`gpui 0.2.2`) DirectX 硬件加速渲染，支持跟随 Windows 11 系统浅色/深色模式自动切换（含 DWM 标题栏暗色属性与圆角窗口）。
  - 自定义 Win11 双层顶栏，支持自由拖拽、贴靠最大化、快速新建、主题切换与“收起托盘”。
  - 全局右键菜单：支持在月/周/日视图、7 天看板及侧边栏日历上右键编辑、复制、推迟、切换提醒、快速新建与日历管理。
- **开机自启与后台托盘**：
  - 单实例运行互斥锁，后台驻留时再次打开会自动唤醒主窗口。
  - 系统托盘 (`Shell_NotifyIconW`) 右键菜单支持打开主窗口、快速新建日程、立即同步、切换关闭最小化到托盘与开关开机自启（`--minimized` 静默驻留托盘）。
- **CalDAV 双向同步 (`src/caldav.rs`, `src/ics.rs`)**：
  - 自动发现 `/.well-known/caldav`、`current-user-principal` 与 `calendar-home-set`。
  - 支持 `PROPFIND`、`REPORT` (`calendar-query` / `calendar-multiget`)、`PUT`（含 ETag 并发控制）与 `DELETE`，采用本地 tombstone 队列保证本地删除同步到远端不会回弹。
  - 兼容钉钉日历、Nextcloud、iCloud、Fastmail、Radicale 等 CalDAV 服务（含无 `.ics` 后缀资源路径兼容），同时内置本地离线日历与 SQLite 持久化。
  - 完整支持 RFC 5545 `VCALENDAR` / `VEVENT` / `VALARM`、`RRULE` 重复日程展开以及 `.ics` 导入导出。
- **Windows 11 通知提醒 (`src/win11.rs`, `src/reminder.rs`)**：
  - 自动注册 `CalDavMaster.Schedule` AppUserModelID 与开始菜单快捷方式，通过 WinRT `ToastNotificationManager` 发送带提醒音效的原生通知。
  - 后台调度器每 20 秒检查到期日程与重复实例，并在 `fired_reminders` 表中去重（不会删除已触发的日程）。

## 安装方式

下载 GitHub Release 中的 `CalDavMaster-Setup-1.0.0.exe` 安装向导并按提示安装即可（支持桌面快捷方式与开机静默自启选项）。

## 本地构建与打包

```powershell
# 运行全部单元测试与 Mock CalDAV 集成测试
cargo test

# 构建 Release 可执行文件
cargo build --release

# 使用 Inno Setup 6 编译 Setup 安装包 (输出到 dist/CalDavMaster-Setup-1.0.0.exe)
ISCC.exe installer\CalDavMaster.iss
```
