//! Biểu tượng khay, menu, tường lửa và khởi động cùng Windows.
use crate::server::Server;
use std::cell::{Cell, RefCell};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicIsize, Ordering};
use std::sync::{Arc, Mutex};
use windows_sys::Win32::Foundation::*;
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::Registry::*;
use windows_sys::Win32::System::Threading::CreateMutexW;
use windows_sys::Win32::UI::Shell::*;
use windows_sys::Win32::UI::WindowsAndMessaging::*;

const WM_TRAY: u32 = WM_APP + 1;
const WM_NOTE: u32 = WM_APP + 2;
const WM_OPEN: u32 = WM_APP + 3;
const ID_WEB: usize = 1;
const ID_AUTORUN: usize = 2;
const ID_FIREWALL: usize = 3;
const ID_LOG: usize = 4;
const ID_EXIT: usize = 5;
const ID_PRINTER: usize = 100;

static HWND_MAIN: AtomicIsize = AtomicIsize::new(0);
static NOTES: Mutex<Vec<(String, String)>> = Mutex::new(vec![]);

thread_local! {
    static SRV: RefCell<Option<Arc<Server>>> = const { RefCell::new(None) };
    static TASKBAR: Cell<u32> = const { Cell::new(0) };
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

fn copy(dst: &mut [u16], s: &str) {
    let n = dst.len() - 1;
    dst.fill(0);
    dst[..n].iter_mut().zip(s.encode_utf16()).for_each(|(d, c)| *d = c);
}

fn hwnd() -> HWND {
    HWND_MAIN.load(Ordering::Relaxed) as HWND
}

fn note(t: &str, m: &str) {
    if let Ok(mut n) = NOTES.lock() {
        n.push((t.into(), m.into()));
    }
    unsafe { PostMessageW(hwnd(), WM_NOTE, 0, 0) };
}

pub fn run() {
    unsafe {
        let cls = wide("9AirPrintTray");
        let _m = CreateMutexW(null(), 1, wide("Local\\9AirPrintSingle").as_ptr());
        if GetLastError() == ERROR_ALREADY_EXISTS {
            // Mở lần hai: hiện trang máy in của bản đang chạy.
            let h = FindWindowW(cls.as_ptr(), null());
            PostMessageW(h, WM_OPEN, 0, 0);
            return;
        }
        replace_old();
        let inst = GetModuleHandleW(null());
        let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: inst, lpszClassName: cls.as_ptr(), ..std::mem::zeroed() };
        RegisterClassW(&wc);
        let h = CreateWindowExW(0, cls.as_ptr(), wide("9AirPrint").as_ptr(), 0, 0, 0, 0, 0, null_mut(), null_mut(), inst, null());
        HWND_MAIN.store(h as isize, Ordering::Relaxed);
        TASKBAR.set(RegisterWindowMessageW(wide("TaskbarCreated").as_ptr()));
        let _ = crate::NOTIFY.set(note);
        let s = match crate::start() {
            Ok(s) => s,
            Err(e) => {
                MessageBoxW(null_mut(), wide(&e).as_ptr(), wide("9AirPrint").as_ptr(), MB_ICONERROR);
                return;
            }
        };
        let port = s.port;
        SRV.with(|c| *c.borrow_mut() = Some(s.clone()));
        icon(NIM_ADD, None);
        let first = s.cfg.lock().is_ok_and(|c| !c.firewall);
        if first {
            let q = "Cho phép các máy khác trong mạng LAN in qua máy này?\n\nWindows sẽ hỏi quyền quản trị để mở tường lửa cho 9AirPrint.";
            if MessageBoxW(null_mut(), wide(q).as_ptr(), wide("9AirPrint").as_ptr(), MB_YESNO | MB_ICONQUESTION | MB_SETFOREGROUND) == IDYES {
                firewall();
            }
            if let Ok(mut c) = s.cfg.lock() {
                c.firewall = true;
                c.save();
            }
            open_web(port);
        } else {
            note("9AirPrint đang chạy", "Bấm biểu tượng để xem danh sách máy in.");
        }
        let mut m: MSG = std::mem::zeroed();
        while GetMessageW(&mut m, null_mut(), 0, 0) > 0 {
            TranslateMessage(&m);
            DispatchMessageW(&m);
        }
        icon(NIM_DELETE, None);
        // Rút lời quảng bá để máy khác không còn thấy máy in ảo ảnh.
        crate::STOP.store(1, Ordering::Relaxed);
        for _ in 0..30 {
            if crate::STOP.load(Ordering::Relaxed) == 2 {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(100));
        }
    }
}

/// Bản đầu mang tên 9PrintShare: cho nó thoát và chuyển cấu hình sang.
unsafe fn replace_old() {
    let old = wide("9PrintShareTray");
    let h = FindWindowW(old.as_ptr(), null());
    let new = crate::config::dir();
    let ini = new.with_file_name("9PrintShare").join("config.ini");
    if !new.join("config.ini").exists() {
        if let Ok(raw) = std::fs::read(&ini) {
            let mut c = crate::config::Config::parse(&String::from_utf8_lossy(&raw));
            // File exe mới nên phải mở tường lửa lại.
            c.firewall = false;
            c.save();
        }
    }
    let (k, n) = (wide(RUN), wide("9PrintShare"));
    if RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr()) == 0 {
        set_autorun(true);
    }
    if !h.is_null() {
        PostMessageW(h, WM_CLOSE, 0, 0);
        let port = crate::config::Config::load().port;
        for _ in 0..60 {
            std::thread::sleep(std::time::Duration::from_millis(100));
            if FindWindowW(old.as_ptr(), null()).is_null() && std::net::TcpListener::bind(("0.0.0.0", port)).is_ok() {
                break;
            }
        }
    }
}

fn icon(op: NOTIFY_ICON_MESSAGE, balloon: Option<(&str, &str)>) {
    unsafe {
        let mut n: NOTIFYICONDATAW = std::mem::zeroed();
        n.cbSize = std::mem::size_of::<NOTIFYICONDATAW>() as u32;
        n.hWnd = hwnd();
        n.uID = 1;
        n.uFlags = NIF_ICON | NIF_MESSAGE | NIF_TIP;
        n.uCallbackMessage = WM_TRAY;
        n.hIcon = LoadIconW(GetModuleHandleW(null()), 1 as _);
        copy(&mut n.szTip, "9AirPrint - máy chủ in");
        if let Some((t, m)) = balloon {
            n.uFlags |= NIF_INFO;
            n.dwInfoFlags = NIIF_USER;
            copy(&mut n.szInfoTitle, t);
            copy(&mut n.szInfo, m);
        }
        Shell_NotifyIconW(op, &n);
    }
}

fn shell(verb: &str, file: &str, args: &str, show: i32) {
    let a = wide(args);
    unsafe {
        ShellExecuteW(null_mut(), wide(verb).as_ptr(), wide(file).as_ptr(), if args.is_empty() { null() } else { a.as_ptr() }, null(), show as _);
    }
}

fn open_web(port: u16) {
    // Dùng IP trong mạng để địa chỉ hiện ra copy sang máy khác được ngay.
    let ip = std::net::UdpSocket::bind("0.0.0.0:0")
        .and_then(|s| s.connect("10.255.255.255:1").and_then(|_| s.local_addr()))
        .map(|a| a.ip().to_string())
        .unwrap_or("127.0.0.1".into());
    shell("open", &format!("http://{ip}:{port}/"), "", SW_SHOWNORMAL as _);
}

fn firewall() {
    let Ok(exe) = std::env::current_exe() else { return };
    let e = exe.display();
    // Xoá cả luật chặn cũ (Windows tự tạo khi người dùng từng bấm Cancel) vì luật chặn luôn thắng.
    let a = format!(
        "/c netsh advfirewall firewall delete rule name=all program=\"{e}\" & netsh advfirewall firewall add rule name=\"9AirPrint\" dir=in action=allow program=\"{e}\" profile=any remoteip=localsubnet,10.0.0.0/8,172.16.0.0/12,192.168.0.0/16"
    );
    shell("runas", "cmd.exe", &a, SW_HIDE as _);
}

const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";

fn autorun() -> bool {
    unsafe { RegGetValueW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), wide("9AirPrint").as_ptr(), RRF_RT_REG_SZ, null_mut(), null_mut(), null_mut()) == 0 }
}

fn set_autorun(on: bool) {
    unsafe {
        let (k, n) = (wide(RUN), wide("9AirPrint"));
        if on {
            let Ok(exe) = std::env::current_exe() else { return };
            let v = wide(&format!("\"{}\"", exe.display()));
            RegSetKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr(), REG_SZ, v.as_ptr() as _, (v.len() * 2) as u32);
        } else {
            RegDeleteKeyValueW(HKEY_CURRENT_USER, k.as_ptr(), n.as_ptr());
        }
    }
}

fn menu(h: HWND) {
    let Some(s) = SRV.with(|c| c.borrow().clone()) else { return };
    let all = s.all.lock().map(|a| a.clone()).unwrap_or_default();
    unsafe {
        let (m, sub) = (CreatePopupMenu(), CreatePopupMenu());
        let add = |m: HMENU, id: usize, t: &str, on: bool| {
            // Dấu & trong tên máy in phải nhân đôi để không thành phím tắt.
            AppendMenuW(m, MF_STRING | if on { MF_CHECKED } else { 0 }, id, wide(t).as_ptr());
        };
        if let Ok(c) = s.cfg.lock() {
            for (i, (name, virt)) in all.iter().enumerate() {
                add(sub, ID_PRINTER + i, &name.replace('&', "&&"), c.is_shared(name, *virt));
            }
        }
        if all.is_empty() {
            AppendMenuW(sub, MF_STRING | MF_GRAYED, 0, wide("Máy này chưa có máy in").as_ptr());
        }
        add(m, ID_WEB, "Mở trang máy in", false);
        AppendMenuW(m, MF_POPUP, sub as usize, wide("Máy in chia sẻ").as_ptr());
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(m, ID_AUTORUN, "Khởi động cùng Windows", autorun());
        add(m, ID_FIREWALL, "Mở tường lửa lại", false);
        add(m, ID_LOG, "Xem nhật ký", false);
        AppendMenuW(m, MF_SEPARATOR, 0, null());
        add(m, ID_EXIT, "Thoát", false);
        SetMenuDefaultItem(m, ID_WEB as u32, 0);
        let mut p = POINT { x: 0, y: 0 };
        GetCursorPos(&mut p);
        SetForegroundWindow(h);
        let id = TrackPopupMenu(m, TPM_RETURNCMD | TPM_RIGHTBUTTON, p.x, p.y, 0, h, null()) as usize;
        DestroyMenu(m);
        PostMessageW(h, WM_NULL, 0, 0);
        match id {
            ID_WEB => open_web(s.port),
            ID_AUTORUN => set_autorun(!autorun()),
            ID_FIREWALL => firewall(),
            ID_LOG => shell("open", "notepad.exe", &format!("\"{}\"", crate::config::dir().join("log.txt").display()), SW_SHOWNORMAL as _),
            ID_EXIT => {
                DestroyWindow(h);
            }
            _ if id >= ID_PRINTER => {
                if let (Some((name, virt)), Ok(mut c)) = (all.get(id - ID_PRINTER), s.cfg.lock()) {
                    c.toggle(name, *virt);
                    c.save();
                    crate::RESCAN.store(1, Ordering::Relaxed);
                }
            }
            _ => {}
        }
    }
}

unsafe extern "system" fn wndproc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        WM_TRAY => match lp as u32 {
            WM_LBUTTONUP | NIN_BALLOONUSERCLICK => {
                if let Some(s) = SRV.with(|c| c.borrow().clone()) {
                    open_web(s.port);
                }
            }
            WM_RBUTTONUP => menu(h),
            _ => {}
        },
        WM_OPEN => {
            if let Some(s) = SRV.with(|c| c.borrow().clone()) {
                open_web(s.port);
            }
        }
        WM_NOTE => {
            let l = NOTES.lock().map(|mut n| std::mem::take(&mut *n)).unwrap_or_default();
            if let Some((t, m)) = l.last() {
                icon(NIM_MODIFY, Some((t, m)));
            }
        }
        WM_DESTROY => PostQuitMessage(0),
        _ if msg != 0 && msg == TASKBAR.get() => icon(NIM_ADD, None),
        _ => return DefWindowProcW(h, msg, wp, lp),
    }
    0
}
