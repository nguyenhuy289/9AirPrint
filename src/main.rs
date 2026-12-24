#![cfg_attr(windows, windows_subsystem = "windows")]
//! 9AirPrint: biến máy in của PC này thành máy in mạng chuẩn IPP Everywhere / AirPrint.

mod backend;
mod config;
#[cfg(windows)]
mod gdi;
mod http;
mod ipp;
mod mdns;
mod raster;
mod server;
#[cfg(windows)]
mod tray;
mod web;

use config::Config;
use server::Server;
use std::io::Write;
use std::net::{Ipv4Addr, TcpListener};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

pub static NOTIFY: OnceLock<fn(&str, &str)> = OnceLock::new();
static LOG: Mutex<()> = Mutex::new(());

pub fn log(m: &str) {
    let _g = LOG.lock();
    if cfg!(not(windows)) {
        eprintln!("{m}");
        return;
    }
    let p = config::dir().join("log.txt");
    if std::fs::metadata(&p).is_ok_and(|m| m.len() > 2 << 20) {
        let _ = std::fs::rename(&p, config::dir().join("log.cu.txt"));
    }
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(p) {
        let _ = writeln!(f, "{} {m}", stamp());
    }
}

#[cfg(windows)]
fn stamp() -> String {
    let mut t = unsafe { std::mem::zeroed() };
    unsafe { windows_sys::Win32::System::SystemInformation::GetLocalTime(&mut t) };
    format!("{:04}-{:02}-{:02} {:02}:{:02}:{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond)
}
#[cfg(not(windows))]
fn stamp() -> String {
    String::new()
}

/// Báo cho người ngồi ở máy chủ biết (bong bóng ở khay).
pub fn notify(title: &str, msg: &str) {
    log(&format!("{title}: {msg}"));
    if let Some(f) = NOTIFY.get() {
        f(title, msg);
    }
}

fn host_name() -> String {
    std::env::var("COMPUTERNAME")
        .or_else(|_| std::env::var("HOSTNAME"))
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "MAY-CHU-IN".into())
}

/// Mở cổng, dựng máy chủ và các luồng nền.
pub fn start() -> Result<Arc<Server>, String> {
    let _ = std::fs::create_dir_all(config::dir());
    let mut cfg = Config::load();
    let mut tries = vec![cfg.port];
    tries.extend([631, 8631, 8632, 18631]);
    let l = tries.iter().find_map(|p| TcpListener::bind((Ipv4Addr::UNSPECIFIED, *p)).ok());
    let l = l.ok_or("Không mở được cổng 631 và các cổng dự phòng. Có thể 9AirPrint đang chạy ở tài khoản khác.")?;
    let port = l.local_addr().map_err(|e| e.to_string())?.port();
    if port != cfg.port {
        log(&format!("Cổng {} đang bận, chuyển sang {port}", cfg.port));
        // Ghi lại để lần sau vẫn đúng cổng này, máy khách đã cài không bị mất kết nối.
        cfg.port = port;
        cfg.save();
    }
    let s = Server::new(cfg, port, host_name());
    log(&format!("Khởi động, cổng {port}"));

    let (a, b) = (s.clone(), s.clone());
    std::thread::spawn(move || accept(l, a));
    std::thread::spawn(move || watch(b));
    Ok(s)
}

fn accept(l: TcpListener, s: Arc<Server>) {
    static LIVE: AtomicUsize = AtomicUsize::new(0);
    for c in l.incoming() {
        let Ok(c) = c else {
            std::thread::sleep(Duration::from_millis(100));
            continue;
        };
        let ip = c.peer_addr().map(|a| a.ip());
        if !ip.is_ok_and(http::is_local) || LIVE.load(Ordering::Relaxed) >= 200 {
            continue;
        }
        LIVE.fetch_add(1, Ordering::Relaxed);
        let s = s.clone();
        let r = std::thread::Builder::new().spawn(move || {
            let _ = http::serve(c, |q, body| match (q.method.as_str(), q.ctype.as_str()) {
                ("POST", "application/ipp") => s.ipp(q, body),
                ("GET" | "HEAD", _) => web::handle(&s, q),
                _ => http::Response::text("405 Method Not Allowed", "Không hỗ trợ"),
            });
            LIVE.fetch_sub(1, Ordering::Relaxed);
        });
        if r.is_err() {
            LIVE.fetch_sub(1, Ordering::Relaxed);
        }
    }
}

/// Theo dõi máy in cắm thêm/rút ra và quảng bá lại trong mạng.
fn watch(s: Arc<Server>) {
    let mut m = mdns::Mdns::start();
    let publish = |m: &mut Option<mdns::Mdns>| {
        if let Some(m) = m {
            let l = s.printers.lock().map(|p| p.clone()).unwrap_or_default();
            m.publish(&l, &s.host, s.port);
        }
    };
    s.rescan();
    log(&format!("Đang chia sẻ {} máy in", s.printers.lock().map_or(0, |p| p.len())));
    s.refresh_status();
    publish(&mut m);
    let mut n = 0u32;
    loop {
        std::thread::sleep(Duration::from_secs(1));
        if STOP.load(Ordering::Relaxed) != 0 {
            if let Some(m) = m.take() {
                m.stop();
            }
            STOP.store(2, Ordering::Relaxed);
            return;
        }
        n += 1;
        let ask = RESCAN.swap(0, Ordering::Relaxed) != 0;
        if n % 10 == 0 {
            s.sweep();
        }
        if (ask || n % 60 == 0) && s.rescan() {
            publish(&mut m);
            s.refresh_status();
        }
        if n % if s.is_viewed() { 4 } else { 30 } == 0 {
            s.refresh_status();
        }
    }
}

/// 1: yêu cầu dừng, 2: đã rút lời quảng bá xong.
pub static STOP: AtomicUsize = AtomicUsize::new(0);
pub static RESCAN: AtomicUsize = AtomicUsize::new(0);

#[cfg(windows)]
fn main() {
    if std::env::args().any(|a| a == "--headless") {
        match start() {
            Ok(_) => loop {
                std::thread::park();
            },
            Err(e) => log(&e),
        }
        return;
    }
    tray::run();
}

#[cfg(not(windows))]
fn main() {
    if let Err(e) = start() {
        eprintln!("{e}");
        std::process::exit(1);
    }
    loop {
        std::thread::park();
    }
}
