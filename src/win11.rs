use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::mpsc::Sender;

use anyhow::Result;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TrayCommand {
    ShowWindow,
    NewEvent,
    SyncNow,
    TestNotification,
    ToggleMinimizeToTray,
    ToggleStartup,
    Quit,
}

static MAIN_HWND: AtomicIsize = AtomicIsize::new(0);

pub fn set_main_hwnd(hwnd: isize) {
    MAIN_HWND.store(hwnd, Ordering::SeqCst);
    #[cfg(target_os = "windows")]
    {
        imp::set_window_title(hwnd, "CalDavMaster - Win11 日程与同步");
        imp::apply_window_icon(hwnd);
    }
}

pub fn get_main_hwnd() -> isize {
    MAIN_HWND.load(Ordering::SeqCst)
}

#[cfg(target_os = "windows")]
mod imp {
    use std::ffi::OsStr;
    use std::mem::ManuallyDrop;
    use std::os::windows::ffi::OsStrExt;
    use std::sync::{Mutex, OnceLock};
    use std::sync::atomic::{AtomicBool, AtomicIsize, AtomicU32, Ordering};
    use std::sync::mpsc::Sender;

    use anyhow::{Context, Result};
    use directories::{BaseDirs, ProjectDirs};
    use windows::Data::Xml::Dom::XmlDocument;
    use windows::UI::Notifications::{ToastNotification, ToastNotificationManager};
    use windows::Win32::Foundation::{
        ERROR_ALREADY_EXISTS, GetLastError, HWND, LPARAM, LRESULT, POINT, PROPERTYKEY, WPARAM,
    };
    use windows::Win32::Graphics::Dwm::{
        DWMWA_USE_IMMERSIVE_DARK_MODE, DWMWA_WINDOW_CORNER_PREFERENCE, DWMWCP_ROUND,
        DwmSetWindowAttribute,
    };
    use windows::Win32::Graphics::Gdi::{
        BITMAPINFO, BITMAPINFOHEADER, BI_RGB, CreateBitmap, CreateCompatibleDC, CreateDIBSection,
        DIB_RGB_COLORS, DeleteDC, DeleteObject,
    };
    use windows::Win32::System::Com::StructuredStorage::{
        PROPVARIANT, PROPVARIANT_0, PROPVARIANT_0_0, PROPVARIANT_0_0_0, PropVariantClear,
    };
    use windows::Win32::System::Com::{
        CLSCTX_INPROC_SERVER, COINIT_APARTMENTTHREADED, COINIT_MULTITHREADED, CoCreateInstance,
        CoInitializeEx, CoTaskMemAlloc, CoUninitialize, IPersistFile,
    };
    use windows::Win32::System::LibraryLoader::GetModuleHandleW;
    use windows::Win32::System::Registry::{
        HKEY_CURRENT_USER, KEY_READ, KEY_WRITE, REG_BINARY, REG_DWORD, REG_OPTION_NON_VOLATILE,
        REG_SZ, RegCloseKey, RegCreateKeyExW, RegDeleteValueW, RegOpenKeyExW, RegQueryValueExW,
        RegSetValueExW,
    };
    use windows::Win32::System::Threading::CreateMutexW;
    use windows::Win32::System::Variant::VT_LPWSTR;
    use windows::Win32::UI::Shell::PropertiesSystem::IPropertyStore;
    use windows::Win32::UI::Shell::{
        IShellLinkW, NIF_ICON, NIF_MESSAGE, NIF_TIP, NIM_ADD, NIM_DELETE, NIM_MODIFY,
        NOTIFYICONDATAW, SetCurrentProcessExplicitAppUserModelID, Shell_NotifyIconW, ShellLink,
    };
    use windows::Win32::UI::WindowsAndMessaging::{
        ASFW_ANY, AllowSetForegroundWindow, AppendMenuW, CreateIconIndirect, CreatePopupMenu,
        CreateWindowExW, DefWindowProcW, DestroyIcon, DestroyMenu, DispatchMessageW, FindWindowW,
        GetCursorPos, GetMessageW, HICON, ICON_BIG, ICON_SMALL, ICONINFO, IsIconic, MF_CHECKED,
        MF_SEPARATOR, MF_STRING, MF_UNCHECKED, MSG, PostMessageW, PostQuitMessage, RegisterClassW,
        RegisterWindowMessageW, SW_HIDE, SW_RESTORE, SW_SHOW, SendMessageW, SetForegroundWindow,
        SetMenuDefaultItem, SetWindowTextW, ShowWindow, TPM_BOTTOMALIGN, TPM_LEFTALIGN,
        TrackPopupMenu, TranslateMessage, WINDOW_EX_STYLE, WM_APP, WM_CLOSE, WM_COMMAND,
        WM_DESTROY, WM_LBUTTONDBLCLK, WM_LBUTTONUP, WM_NULL, WM_RBUTTONUP, WM_SETICON, WNDCLASSW,
        WS_OVERLAPPEDWINDOW,
    };
    use windows_core::{GUID, HSTRING, Interface, PCWSTR, PWSTR};

    use super::{TrayCommand, get_main_hwnd};

    const APP_ICON_PNG: &[u8] = include_bytes!("../assets/app_icon.png");
    const APP_ICON_ICO: &[u8] = include_bytes!("../assets/app_icon.ico");
    const TRAY_ICON_32_BGRA: &[u8] = include_bytes!("../assets/tray_icon_32.bgra");
    const TASKBAR_ICON_64_BGRA: &[u8] = include_bytes!("../assets/taskbar_icon_64.bgra");

    pub const APP_AUMID: &str = "CalDavMaster.Schedule";
    const POWERSHELL_AUMID: &str =
        r"{1AC14E77-02E7-4E5D-B744-2EB1AE5198B7}\WindowsPowerShell\v1.0\powershell.exe";
    const APP_DISPLAY_NAME: &str = "CalDavMaster 日程";
    const TRAY_WINDOW_CLASS: &str = "CalDavMasterTrayClass";
    const SINGLE_INSTANCE_MUTEX: &str = r"Local\CalDavMaster_SingleInstance_Mutex";

    const WM_TRAY_ICON: u32 = WM_APP + 100;
    const WM_ACTIVATE_EXISTING: u32 = WM_APP + 101;
    const CMD_SHOW: usize = 1001;
    const CMD_NEW_EVENT: usize = 1002;
    const CMD_SYNC: usize = 1003;
    const CMD_TEST_NOTIFY: usize = 1004;
    const CMD_TOGGLE_TRAY: usize = 1005;
    const CMD_TOGGLE_STARTUP: usize = 1006;
    const CMD_QUIT: usize = 1007;

    static INITIALIZED: AtomicBool = AtomicBool::new(false);
    static INSTANCE_MUTEX: AtomicIsize = AtomicIsize::new(0);
    static TRAY_HWND: AtomicIsize = AtomicIsize::new(0);
    static TASKBAR_CREATED_MSG: AtomicU32 = AtomicU32::new(0);
    static MINIMIZE_TO_TRAY_ENABLED: AtomicBool = AtomicBool::new(true);
    static STARTUP_ENABLED: AtomicBool = AtomicBool::new(false);
    static TRAY_TIP: OnceLock<Mutex<String>> = OnceLock::new();
    static TRAY_SENDER: OnceLock<Sender<TrayCommand>> = OnceLock::new();

    fn to_wide_null(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn persisted_icon_paths() -> Option<(std::path::PathBuf, std::path::PathBuf)> {
        let proj = ProjectDirs::from("com", "CalDavMaster", "CalDavMaster")?;
        let dir = proj.data_local_dir();
        let _ = std::fs::create_dir_all(dir);
        let png_path = dir.join("app_icon.png");
        let ico_path = dir.join("app_icon.ico");
        let _ = std::fs::write(&png_path, APP_ICON_PNG);
        let _ = std::fs::write(&ico_path, APP_ICON_ICO);
        Some((png_path, ico_path))
    }

    pub fn ensure_win11_app_identity() {
        if INITIALIZED.swap(true, Ordering::SeqCst) {
            return;
        }
        unsafe {
            let _ = persisted_icon_paths();
            let aumid_w = to_wide_null(APP_AUMID);
            let _ = SetCurrentProcessExplicitAppUserModelID(PCWSTR(aumid_w.as_ptr()));
            let _ = register_aumid_registry();
            let _ = ensure_start_menu_shortcut();
        }
    }

    unsafe fn register_aumid_registry() -> Result<()> {
        let subkey = to_wide_null(&format!(r"Software\Classes\AppUserModelId\{APP_AUMID}"));
        let mut hkey = Default::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        if status.is_err() {
            anyhow::bail!("RegCreateKeyExW failed: {:?}", status);
        }

        let val_name = to_wide_null("DisplayName");
        let val_data = to_wide_null(APP_DISPLAY_NAME);
        let bytes: &[u8] = unsafe {
            std::slice::from_raw_parts(val_data.as_ptr() as *const u8, val_data.len() * 2)
        };
        let _ = unsafe { RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), Some(0), REG_SZ, Some(bytes)) };

        let show_name = to_wide_null("ShowInSettings");
        let one: u32 = 1;
        let one_bytes = one.to_le_bytes();
        let _ = unsafe {
            RegSetValueExW(
                hkey,
                PCWSTR(show_name.as_ptr()),
                Some(0),
                REG_DWORD,
                Some(&one_bytes),
            )
        };

        if let Some((png_path, _)) = persisted_icon_paths() {
            let icon_uri_name = to_wide_null("IconUri");
            let icon_uri_val = to_wide_null(&png_path.to_string_lossy());
            let icon_bytes: &[u8] = unsafe {
                std::slice::from_raw_parts(icon_uri_val.as_ptr() as *const u8, icon_uri_val.len() * 2)
            };
            let _ = unsafe {
                RegSetValueExW(
                    hkey,
                    PCWSTR(icon_uri_name.as_ptr()),
                    Some(0),
                    REG_SZ,
                    Some(icon_bytes),
                )
            };
        }

        let _ = unsafe { RegCloseKey(hkey) };
        Ok(())
    }

    unsafe fn ensure_start_menu_shortcut() -> Result<()> {
        let exe_path = std::env::current_exe()?;
        let Some(base_dirs) = BaseDirs::new() else {
            return Ok(());
        };
        let programs_dir = base_dirs
            .data_dir()
            .join(r"Microsoft\Windows\Start Menu\Programs");
        let _ = std::fs::create_dir_all(&programs_dir);
        let lnk_path = programs_dir.join("CalDavMaster.lnk");

        let hr = unsafe { CoInitializeEx(None, COINIT_APARTMENTTHREADED) };
        let need_uninit = hr.is_ok();

        let res: Result<()> = (|| unsafe {
            let shell_link: IShellLinkW =
                CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
            let exe_w = to_wide_null(&exe_path.to_string_lossy());
            shell_link.SetPath(PCWSTR(exe_w.as_ptr()))?;
            if let Some(dir) = exe_path.parent() {
                let dir_w = to_wide_null(&dir.to_string_lossy());
                let _ = shell_link.SetWorkingDirectory(PCWSTR(dir_w.as_ptr()));
            }
            let desc_w = to_wide_null(APP_DISPLAY_NAME);
            let _ = shell_link.SetDescription(PCWSTR(desc_w.as_ptr()));
            if let Some((_, ico_path)) = persisted_icon_paths() {
                let ico_w = to_wide_null(&ico_path.to_string_lossy());
                let _ = shell_link.SetIconLocation(PCWSTR(ico_w.as_ptr()), 0);
            }

            let prop_store: IPropertyStore = shell_link.cast()?;
            // PKEY_AppUserModel_ID: {9F4C2855-9F79-4B39-A8D0-E1D42DE1D5F3}, pid = 5
            let pkey = PROPERTYKEY {
                fmtid: GUID::from_u128(0x9F4C2855_9F79_4B39_A8D0_E1D42DE1D5F3),
                pid: 5,
            };
            let aumid_w = to_wide_null(APP_AUMID);
            let byte_len = aumid_w.len() * std::mem::size_of::<u16>();
            let com_ptr = CoTaskMemAlloc(byte_len) as *mut u16;
            if com_ptr.is_null() {
                anyhow::bail!("CoTaskMemAlloc failed");
            }
            std::ptr::copy_nonoverlapping(aumid_w.as_ptr(), com_ptr, aumid_w.len());

            let mut propvar = PROPVARIANT {
                Anonymous: PROPVARIANT_0 {
                    Anonymous: ManuallyDrop::new(PROPVARIANT_0_0 {
                        vt: VT_LPWSTR,
                        wReserved1: 0,
                        wReserved2: 0,
                        wReserved3: 0,
                        Anonymous: PROPVARIANT_0_0_0 {
                            pwszVal: PWSTR(com_ptr),
                        },
                    }),
                },
            };
            let set_res = prop_store.SetValue(&pkey, &propvar);
            let _ = PropVariantClear(&mut propvar);
            set_res?;
            prop_store.Commit()?;

            let persist: IPersistFile = shell_link.cast()?;
            let lnk_w = to_wide_null(&lnk_path.to_string_lossy());
            persist.Save(PCWSTR(lnk_w.as_ptr()), true)?;
            Ok(())
        })();

        if need_uninit {
            unsafe { CoUninitialize() };
        }
        res
    }

    fn xml_escape(s: &str) -> String {
        s.replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;")
            .replace('"', "&quot;")
            .replace('\'', "&apos;")
    }

    pub fn send_toast_notification(title: &str, body: &str) -> Result<()> {
        ensure_win11_app_identity();

        let hr = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED) };
        let need_uninit = hr.is_ok();

        let icon_xml = persisted_icon_paths()
            .map(|(png_path, _)| {
                let uri = format!("file:///{}", png_path.to_string_lossy().replace('\\', "/"));
                format!(
                    r#"<image placement="appLogoOverride" hint-crop="none" src="{}"/>"#,
                    xml_escape(&uri)
                )
            })
            .unwrap_or_default();

        let xml_str = format!(
            r#"<toast scenario="reminder">
  <visual>
    <binding template="ToastGeneric">
      {}
      <text>{}</text>
      <text>{}</text>
      <text placement="attribution">CalDavMaster 日程提醒</text>
    </binding>
  </visual>
  <audio src="ms-winsoundevent:Notification.Reminder" />
</toast>"#,
            icon_xml,
            xml_escape(title),
            xml_escape(body)
        );

        let res = (|| -> Result<()> {
            let xml_doc = XmlDocument::new().context("XmlDocument::new failed")?;
            xml_doc
                .LoadXml(&HSTRING::from(xml_str))
                .context("XmlDocument::LoadXml failed")?;

            let toast = ToastNotification::CreateToastNotification(&xml_doc)
                .context("CreateToastNotification failed")?;

            // Prefer our registered Win11 AUMID, fall back to PowerShell AUMID if shell hasn't indexed yet
            let notifier =
                ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(APP_AUMID))
                    .or_else(|_| {
                        ToastNotificationManager::CreateToastNotifierWithId(&HSTRING::from(
                            POWERSHELL_AUMID,
                        ))
                    })
                    .context("CreateToastNotifierWithId failed")?;

            notifier.Show(&toast).context("ToastNotifier::Show failed")?;
            Ok(())
        })();

        if need_uninit {
            unsafe { CoUninitialize() };
        }
        res
    }

    pub fn apply_win11_dwm_style(hwnd_isize: isize, is_dark: bool) {
        if hwnd_isize == 0 {
            return;
        }
        let hwnd = HWND(hwnd_isize as *mut core::ffi::c_void);
        unsafe {
            let dark_val: i32 = if is_dark { 1 } else { 0 };
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_USE_IMMERSIVE_DARK_MODE,
                &dark_val as *const _ as *const _,
                std::mem::size_of::<i32>() as u32,
            );
            let corner = DWMWCP_ROUND;
            let _ = DwmSetWindowAttribute(
                hwnd,
                DWMWA_WINDOW_CORNER_PREFERENCE,
                &corner as *const _ as *const _,
                std::mem::size_of_val(&corner) as u32,
            );
        }
    }

    pub fn is_system_dark_mode() -> bool {
        let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Themes\Personalize");
        let val_name = to_wide_null("AppsUseLightTheme");
        let mut hkey = Default::default();
        let ok = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
        };
        if ok.is_err() {
            return false;
        }
        let mut data: u32 = 1;
        let mut size = std::mem::size_of::<u32>() as u32;
        let res = unsafe {
            RegQueryValueExW(
                hkey,
                PCWSTR(val_name.as_ptr()),
                None,
                None,
                Some(&mut data as *mut u32 as *mut u8),
                Some(&mut size),
            )
        };
        let _ = unsafe { RegCloseKey(hkey) };
        if res.is_ok() {
            data == 0
        } else {
            false
        }
    }

    pub fn set_window_title(hwnd_isize: isize, title: &str) {
        if hwnd_isize == 0 {
            return;
        }
        let hwnd = HWND(hwnd_isize as *mut core::ffi::c_void);
        let w = to_wide_null(title);
        unsafe {
            let _ = SetWindowTextW(hwnd, PCWSTR(w.as_ptr()));
        }
    }

    pub fn apply_window_icon(hwnd_isize: isize) {
        if hwnd_isize == 0 {
            return;
        }
        let hwnd = HWND(hwnd_isize as *mut core::ffi::c_void);
        unsafe {
            if let Some(big) = create_hicon_from_bgra(TASKBAR_ICON_64_BGRA, 64, 64) {
                let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_BIG as usize)), Some(LPARAM(big.0 as isize)));
            }
            if let Some(small) = create_hicon_from_bgra(TRAY_ICON_32_BGRA, 32, 32) {
                let _ = SendMessageW(hwnd, WM_SETICON, Some(WPARAM(ICON_SMALL as usize)), Some(LPARAM(small.0 as isize)));
            }
        }
    }

    pub fn show_main_window() {
        let hwnd_val = get_main_hwnd();
        if hwnd_val != 0 {
            let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
            unsafe {
                let _ = ShowWindow(hwnd, SW_SHOW);
                if IsIconic(hwnd).as_bool() {
                    let _ = ShowWindow(hwnd, SW_RESTORE);
                }
                let _ = SetForegroundWindow(hwnd);
            }
        }
    }

    pub fn set_run_at_startup(enabled: bool) -> Result<()> {
        let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let val_name = to_wide_null("CalDavMaster");
        let mut hkey = Default::default();
        let status = unsafe {
            RegCreateKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                None,
                REG_OPTION_NON_VOLATILE,
                KEY_WRITE,
                None,
                &mut hkey,
                None,
            )
        };
        if status.is_err() {
            anyhow::bail!("打开注册表 Run 项失败: {:?}", status);
        }

        if enabled {
            let exe = std::env::current_exe()?;
            let cmd = format!("\"{}\" --minimized", exe.to_string_lossy());
            let cmd_w = to_wide_null(&cmd);
            let bytes: &[u8] = unsafe {
                std::slice::from_raw_parts(cmd_w.as_ptr() as *const u8, cmd_w.len() * 2)
            };
            let res = unsafe {
                RegSetValueExW(hkey, PCWSTR(val_name.as_ptr()), Some(0), REG_SZ, Some(bytes))
            };
            let _ = unsafe { RegCloseKey(hkey) };
            if res.is_err() {
                anyhow::bail!("写入开机自启动项失败: {:?}", res);
            }

            // Ensure Windows 11 Task Manager StartupApproved state is also marked enabled (0x02)
            let approved_subkey = to_wide_null(
                r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
            );
            let mut approved_key = Default::default();
            if unsafe {
                RegCreateKeyExW(
                    HKEY_CURRENT_USER,
                    PCWSTR(approved_subkey.as_ptr()),
                    Some(0),
                    None,
                    REG_OPTION_NON_VOLATILE,
                    KEY_WRITE,
                    None,
                    &mut approved_key,
                    None,
                )
            }
            .is_ok()
            {
                let enabled_blob: [u8; 12] = [0x02, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0];
                let _ = unsafe {
                    RegSetValueExW(
                        approved_key,
                        PCWSTR(val_name.as_ptr()),
                        Some(0),
                        REG_BINARY,
                        Some(&enabled_blob),
                    )
                };
                let _ = unsafe { RegCloseKey(approved_key) };
            }
        } else {
            let _ = unsafe { RegDeleteValueW(hkey, PCWSTR(val_name.as_ptr())) };
            let _ = unsafe { RegCloseKey(hkey) };
        }
        STARTUP_ENABLED.store(enabled, Ordering::SeqCst);
        Ok(())
    }

    pub fn is_run_at_startup_enabled() -> bool {
        let subkey = to_wide_null(r"Software\Microsoft\Windows\CurrentVersion\Run");
        let val_name = to_wide_null("CalDavMaster");
        let mut hkey = Default::default();
        let ok = unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(subkey.as_ptr()),
                Some(0),
                KEY_READ,
                &mut hkey,
            )
        };
        if ok.is_err() {
            STARTUP_ENABLED.store(false, Ordering::SeqCst);
            return false;
        }
        let res = unsafe {
            RegQueryValueExW(hkey, PCWSTR(val_name.as_ptr()), None, None, None, None)
        };
        let _ = unsafe { RegCloseKey(hkey) };
        if res.is_err() {
            STARTUP_ENABLED.store(false, Ordering::SeqCst);
            return false;
        }

        // Check if user disabled the startup entry from Windows 11 Task Manager / Settings
        let approved_subkey = to_wide_null(
            r"Software\Microsoft\Windows\CurrentVersion\Explorer\StartupApproved\Run",
        );
        let mut approved_key = Default::default();
        let mut enabled = true;
        if unsafe {
            RegOpenKeyExW(
                HKEY_CURRENT_USER,
                PCWSTR(approved_subkey.as_ptr()),
                Some(0),
                KEY_READ,
                &mut approved_key,
            )
        }
        .is_ok()
        {
            let mut buf = [0u8; 16];
            let mut size = buf.len() as u32;
            if unsafe {
                RegQueryValueExW(
                    approved_key,
                    PCWSTR(val_name.as_ptr()),
                    None,
                    None,
                    Some(buf.as_mut_ptr()),
                    Some(&mut size),
                )
            }
            .is_ok()
                && size >= 1
            {
                // Even values (0x02 / 0x06) mean enabled; odd values (0x03 / 0x01) mean disabled
                enabled = buf[0] % 2 == 0;
            }
            let _ = unsafe { RegCloseKey(approved_key) };
        }
        STARTUP_ENABLED.store(enabled, Ordering::SeqCst);
        enabled
    }

    pub fn try_activate_existing_instance(start_minimized: bool) -> bool {
        let mutex_w = to_wide_null(SINGLE_INSTANCE_MUTEX);
        unsafe {
            if let Ok(handle) = CreateMutexW(None, false, PCWSTR(mutex_w.as_ptr())) {
                let err = GetLastError();
                if err == ERROR_ALREADY_EXISTS {
                    if !start_minimized {
                        let _ = AllowSetForegroundWindow(ASFW_ANY);
                        let cls_w = to_wide_null(TRAY_WINDOW_CLASS);
                        if let Ok(existing_hwnd) = FindWindowW(PCWSTR(cls_w.as_ptr()), PCWSTR::null()) {
                            let _ = PostMessageW(
                                Some(existing_hwnd),
                                WM_ACTIVATE_EXISTING,
                                WPARAM(0),
                                LPARAM(0),
                            );
                        }
                    }
                    return true;
                }
                INSTANCE_MUTEX.store(handle.0 as isize, Ordering::SeqCst);
            }
        }
        false
    }

    pub fn set_tray_flags(minimize_to_tray: bool, launch_at_startup: bool) {
        MINIMIZE_TO_TRAY_ENABLED.store(minimize_to_tray, Ordering::SeqCst);
        STARTUP_ENABLED.store(launch_at_startup, Ordering::SeqCst);
    }

    fn copy_tip_to_nid(nid: &mut NOTIFYICONDATAW, tip_text: &str) {
        nid.szTip.fill(0);
        let tip = to_wide_null(tip_text);
        let copy_len = tip.len().min(nid.szTip.len().saturating_sub(1));
        nid.szTip[..copy_len].copy_from_slice(&tip[..copy_len]);
    }

    pub fn update_tray_tooltip(tip_text: &str) {
        let store = TRAY_TIP.get_or_init(|| Mutex::new("CalDavMaster · Win11 日程与同步".to_string()));
        if let Ok(mut guard) = store.lock() {
            *guard = tip_text.to_string();
        }
        let hwnd_val = TRAY_HWND.load(Ordering::SeqCst);
        if hwnd_val == 0 {
            return;
        }
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: HWND(hwnd_val as *mut core::ffi::c_void),
            uID: 1,
            uFlags: NIF_TIP,
            ..Default::default()
        };
        copy_tip_to_nid(&mut nid, tip_text);
        unsafe {
            let _ = Shell_NotifyIconW(NIM_MODIFY, &nid);
        }
    }

    pub fn remove_tray_icon() {
        let hwnd_val = TRAY_HWND.swap(0, Ordering::SeqCst);
        if hwnd_val == 0 {
            return;
        }
        let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
        let nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            ..Default::default()
        };
        unsafe {
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            let _ = PostMessageW(Some(hwnd), WM_CLOSE, WPARAM(0), LPARAM(0));
        }
    }

    pub fn hide_main_window() {
        let hwnd_val = get_main_hwnd();
        if hwnd_val != 0 {
            let hwnd = HWND(hwnd_val as *mut core::ffi::c_void);
            unsafe {
                let _ = ShowWindow(hwnd, SW_HIDE);
            }
        }
    }

    unsafe fn create_hicon_from_bgra(bgra: &[u8], w: i32, h: i32) -> Option<HICON> {
        if bgra.len() != (w * h * 4) as usize {
            return None;
        }
        let bmi = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top-down
                biPlanes: 1,
                biBitCount: 32,
                biCompression: BI_RGB.0,
                ..Default::default()
            },
            ..Default::default()
        };

        let hdc = unsafe { CreateCompatibleDC(None) };
        let mut bits: *mut core::ffi::c_void = std::ptr::null_mut();
        let hbm_color =
            unsafe { CreateDIBSection(Some(hdc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0) }
                .ok()?;
        if !bits.is_null() {
            unsafe {
                std::ptr::copy_nonoverlapping(bgra.as_ptr(), bits as *mut u8, bgra.len());
            }
        }
        let hbm_mask = unsafe { CreateBitmap(w, h, 1, 1, None) };
        let icon_info = ICONINFO {
            fIcon: true.into(),
            xHotspot: 0,
            yHotspot: 0,
            hbmMask: hbm_mask,
            hbmColor: hbm_color,
        };
        let hicon = unsafe { CreateIconIndirect(&icon_info) }.ok();
        unsafe {
            let _ = DeleteObject(hbm_color.into());
            let _ = DeleteObject(hbm_mask.into());
            let _ = DeleteDC(hdc);
        }
        hicon
    }

    unsafe fn create_calendar_hicon() -> Option<HICON> {
        unsafe { create_hicon_from_bgra(TRAY_ICON_32_BGRA, 32, 32) }
    }

    unsafe fn register_tray_icon(hwnd: HWND, hicon: Option<HICON>) {
        let mut nid = NOTIFYICONDATAW {
            cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
            hWnd: hwnd,
            uID: 1,
            uFlags: NIF_MESSAGE
                | NIF_TIP
                | if hicon.is_some() {
                    NIF_ICON
                } else {
                    Default::default()
                },
            uCallbackMessage: WM_TRAY_ICON,
            hIcon: hicon.unwrap_or_default(),
            ..Default::default()
        };
        let tip = TRAY_TIP
            .get()
            .and_then(|m| m.lock().ok().map(|g| g.clone()))
            .unwrap_or_else(|| "CalDavMaster · Win11 日程与同步".to_string());
        copy_tip_to_nid(&mut nid, &tip);
        let _ = unsafe { Shell_NotifyIconW(NIM_ADD, &nid) };
    }

    unsafe extern "system" fn tray_wnd_proc(
        hwnd: HWND,
        msg: u32,
        wparam: WPARAM,
        lparam: LPARAM,
    ) -> LRESULT {
        let taskbar_created = TASKBAR_CREATED_MSG.load(Ordering::Relaxed);
        if taskbar_created != 0 && msg == taskbar_created {
            let hicon = unsafe { create_calendar_hicon() };
            unsafe { register_tray_icon(hwnd, hicon) };
            if let Some(icon) = hicon {
                let _ = unsafe { DestroyIcon(icon) };
            }
            return LRESULT(0);
        }

        match msg {
            WM_ACTIVATE_EXISTING => {
                show_main_window();
                if let Some(tx) = TRAY_SENDER.get() {
                    let _ = tx.send(TrayCommand::ShowWindow);
                }
                LRESULT(0)
            }
            WM_TRAY_ICON => {
                let event = (lparam.0 as u32) & 0xFFFF;
                if event == WM_LBUTTONUP || event == WM_LBUTTONDBLCLK {
                    show_main_window();
                    if let Some(tx) = TRAY_SENDER.get() {
                        let _ = tx.send(TrayCommand::ShowWindow);
                    }
                } else if event == WM_RBUTTONUP {
                    let mut pt = POINT::default();
                    let _ = unsafe { GetCursorPos(&mut pt) };
                    if let Ok(menu) = unsafe { CreatePopupMenu() } {
                        let show_w = to_wide_null("打开 CalDavMaster 主窗口");
                        let new_ev_w = to_wide_null("快速新建日程");
                        let sync_w = to_wide_null("立即同步 CalDAV");
                        let notify_w = to_wide_null("发送测试通知");
                        let tray_w = to_wide_null("关闭时最小化到托盘");
                        let startup_w = to_wide_null("开机自动启动 (静默驻留)");
                        let quit_w = to_wide_null("彻底退出 CalDavMaster");
                        let tray_flag = if MINIMIZE_TO_TRAY_ENABLED.load(Ordering::Relaxed) {
                            MF_STRING | MF_CHECKED
                        } else {
                            MF_STRING | MF_UNCHECKED
                        };
                        let startup_flag = if STARTUP_ENABLED.load(Ordering::Relaxed) {
                            MF_STRING | MF_CHECKED
                        } else {
                            MF_STRING | MF_UNCHECKED
                        };
                        unsafe {
                            let _ = AppendMenuW(menu, MF_STRING, CMD_SHOW, PCWSTR(show_w.as_ptr()));
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                CMD_NEW_EVENT,
                                PCWSTR(new_ev_w.as_ptr()),
                            );
                            let _ = AppendMenuW(menu, MF_STRING, CMD_SYNC, PCWSTR(sync_w.as_ptr()));
                            let _ = AppendMenuW(
                                menu,
                                MF_STRING,
                                CMD_TEST_NOTIFY,
                                PCWSTR(notify_w.as_ptr()),
                            );
                            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                            let _ = AppendMenuW(
                                menu,
                                tray_flag,
                                CMD_TOGGLE_TRAY,
                                PCWSTR(tray_w.as_ptr()),
                            );
                            let _ = AppendMenuW(
                                menu,
                                startup_flag,
                                CMD_TOGGLE_STARTUP,
                                PCWSTR(startup_w.as_ptr()),
                            );
                            let _ = AppendMenuW(menu, MF_SEPARATOR, 0, PCWSTR::null());
                            let _ = AppendMenuW(menu, MF_STRING, CMD_QUIT, PCWSTR(quit_w.as_ptr()));
                            let _ = SetMenuDefaultItem(menu, 0, 1);
                            let _ = SetForegroundWindow(hwnd);
                            let _ = TrackPopupMenu(
                                menu,
                                TPM_BOTTOMALIGN | TPM_LEFTALIGN,
                                pt.x,
                                pt.y,
                                Some(0),
                                hwnd,
                                None,
                            );
                            let _ = PostMessageW(Some(hwnd), WM_NULL, WPARAM(0), LPARAM(0));
                            let _ = DestroyMenu(menu);
                        }
                    }
                }
                LRESULT(0)
            }
            WM_COMMAND => {
                let cmd_id = wparam.0 & 0xFFFF;
                match cmd_id {
                    CMD_SHOW => {
                        show_main_window();
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::ShowWindow);
                        }
                    }
                    CMD_NEW_EVENT => {
                        show_main_window();
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::NewEvent);
                        }
                    }
                    CMD_SYNC => {
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::SyncNow);
                        }
                    }
                    CMD_TEST_NOTIFY => {
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::TestNotification);
                        }
                    }
                    CMD_TOGGLE_TRAY => {
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::ToggleMinimizeToTray);
                        }
                    }
                    CMD_TOGGLE_STARTUP => {
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::ToggleStartup);
                        }
                    }
                    CMD_QUIT => {
                        if let Some(tx) = TRAY_SENDER.get() {
                            let _ = tx.send(TrayCommand::Quit);
                        }
                        unsafe { PostQuitMessage(0) };
                    }
                    _ => {}
                }
                LRESULT(0)
            }
            WM_DESTROY => {
                unsafe { PostQuitMessage(0) };
                LRESULT(0)
            }
            _ => unsafe { DefWindowProcW(hwnd, msg, wparam, lparam) },
        }
    }

    pub fn start_tray_thread(tx: Sender<TrayCommand>) {
        let _ = TRAY_SENDER.set(tx);
        std::thread::spawn(|| unsafe {
            let taskbar_msg_w = to_wide_null("TaskbarCreated");
            TASKBAR_CREATED_MSG.store(
                RegisterWindowMessageW(PCWSTR(taskbar_msg_w.as_ptr())),
                Ordering::Relaxed,
            );

            let hinstance = GetModuleHandleW(None).unwrap_or_default();
            let class_name = to_wide_null(TRAY_WINDOW_CLASS);
            let wc = WNDCLASSW {
                lpfnWndProc: Some(tray_wnd_proc),
                hInstance: hinstance.into(),
                lpszClassName: PCWSTR(class_name.as_ptr()),
                ..Default::default()
            };
            RegisterClassW(&wc);

            let hwnd = CreateWindowExW(
                WINDOW_EX_STYLE(0),
                PCWSTR(class_name.as_ptr()),
                PCWSTR(class_name.as_ptr()),
                WS_OVERLAPPEDWINDOW,
                0,
                0,
                0,
                0,
                None,
                None,
                Some(hinstance.into()),
                None,
            )
            .unwrap_or_default();

            TRAY_HWND.store(hwnd.0 as isize, Ordering::SeqCst);

            let hicon = create_calendar_hicon();
            register_tray_icon(hwnd, hicon);

            let mut msg = MSG::default();
            while GetMessageW(&mut msg, None, 0, 0).as_bool() {
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }

            TRAY_HWND.store(0, Ordering::SeqCst);
            let nid = NOTIFYICONDATAW {
                cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32,
                hWnd: hwnd,
                uID: 1,
                ..Default::default()
            };
            let _ = Shell_NotifyIconW(NIM_DELETE, &nid);
            if let Some(icon) = hicon {
                let _ = DestroyIcon(icon);
            }
        });
    }
}

pub fn ensure_win11_app_identity() {
    #[cfg(target_os = "windows")]
    imp::ensure_win11_app_identity();
}

pub fn send_toast_notification(title: &str, body: &str) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        imp::send_toast_notification(title, body)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = (title, body);
        Ok(())
    }
}

pub fn apply_win11_dwm_style(hwnd_isize: isize, is_dark: bool) {
    #[cfg(target_os = "windows")]
    imp::apply_win11_dwm_style(hwnd_isize, is_dark);
    #[cfg(not(target_os = "windows"))]
    let _ = (hwnd_isize, is_dark);
}

pub fn show_main_window() {
    #[cfg(target_os = "windows")]
    imp::show_main_window();
}

pub fn hide_main_window() {
    #[cfg(target_os = "windows")]
    imp::hide_main_window();
}

pub fn start_tray_thread(tx: Sender<TrayCommand>) {
    #[cfg(target_os = "windows")]
    imp::start_tray_thread(tx);
    #[cfg(not(target_os = "windows"))]
    let _ = tx;
}

pub fn try_activate_existing_instance(start_minimized: bool) -> bool {
    #[cfg(target_os = "windows")]
    {
        imp::try_activate_existing_instance(start_minimized)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = start_minimized;
        false
    }
}

pub fn set_tray_flags(minimize_to_tray: bool, launch_at_startup: bool) {
    #[cfg(target_os = "windows")]
    imp::set_tray_flags(minimize_to_tray, launch_at_startup);
    #[cfg(not(target_os = "windows"))]
    let _ = (minimize_to_tray, launch_at_startup);
}

pub fn update_tray_tooltip(tip_text: &str) {
    #[cfg(target_os = "windows")]
    imp::update_tray_tooltip(tip_text);
    #[cfg(not(target_os = "windows"))]
    let _ = tip_text;
}

pub fn remove_tray_icon() {
    #[cfg(target_os = "windows")]
    imp::remove_tray_icon();
}

pub fn set_run_at_startup(enabled: bool) -> Result<()> {
    #[cfg(target_os = "windows")]
    {
        imp::set_run_at_startup(enabled)
    }
    #[cfg(not(target_os = "windows"))]
    {
        let _ = enabled;
        Ok(())
    }
}

pub fn is_run_at_startup_enabled() -> bool {
    #[cfg(target_os = "windows")]
    {
        imp::is_run_at_startup_enabled()
    }
    #[cfg(not(target_os = "windows"))]
    false
}

pub fn is_system_dark_mode() -> bool {
    #[cfg(target_os = "windows")]
    {
        imp::is_system_dark_mode()
    }
    #[cfg(not(target_os = "windows"))]
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn win11_identity_does_not_crash() {
        ensure_win11_app_identity();
    }
}
