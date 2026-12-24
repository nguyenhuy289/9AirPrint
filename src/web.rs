//! Trang quản lý máy in, dữ liệu JSON cho trang và file cài máy in cho Windows.
use crate::backend::Caps;
use crate::http::{Request, Response};
use crate::server::{state_text, Printer, Server};
use std::sync::atomic::Ordering;
use std::sync::Arc;

/// Chuỗi JSON, an toàn cả khi nhúng trong thẻ script.
fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' | '\\' => {
                o.push('\\');
                o.push(c);
            }
            '<' | '>' | '&' | '\u{2028}' | '\u{2029}' => o += &format!("\\u{:04x}", c as u32),
            c if c < ' ' => o += &format!("\\u{:04x}", c as u32),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

/// Chỉ nhận Host hợp lệ vì giá trị này được ghi vào file .bat.
fn host_ok(h: &str) -> bool {
    !h.is_empty() && h.len() < 200 && h.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | ':'))
}

pub fn handle(s: &Server, q: &Request) -> Response {
    let base = if !host_ok(&q.host) {
        format!("{}:{}", s.host, s.port)
    } else if q.host.contains(':') {
        q.host.clone()
    } else {
        // Trình duyệt chỉ bỏ cổng khi là 80.
        format!("{}:80", q.host)
    };
    let (path, query) = q.path.split_once('?').unwrap_or((&q.path, ""));
    match path {
        "/icon128.png" => Response::new("200 OK", "image/png", include_bytes!("../assets/icon128.png").to_vec()),
        "/icon512.png" => Response::new("200 OK", "image/png", include_bytes!("../assets/icon512.png").to_vec()),
        "/api/state" => {
            s.mark_viewed();
            Response::new("200 OK", "application/json; charset=utf-8", state(s).into_bytes())
        }
        "/cai.bat" => {
            let ids = query.split('&').find_map(|p| p.strip_prefix("m=")).unwrap_or("").replace("%2C", ",");
            let l: Vec<Arc<Printer>> = ids.split(',').take(200).filter_map(|i| s.find_id(i)).collect();
            if l.is_empty() {
                return Response::text("404 Not Found", "Không có máy in này, hãy tải lại trang");
            }
            let mut r = Response::new("200 OK", "application/octet-stream", script(&l, &s.host, &base).into_bytes());
            let name = if l.len() == 1 { l[0].id.clone() } else { format!("{}-may-in", l.len()) };
            r.extra = format!("Content-Disposition: attachment; filename=\"Cai-{name}.bat\"\r\n");
            r
        }
        _ if path == "/" || path.starts_with("/ipp") => {
            s.mark_viewed();
            let html = include_str!("../assets/index.html").replace("@@BASE@@", &base).replace("\"@@STATE@@\"", &state(s));
            Response::new("200 OK", "text/html; charset=utf-8", html.into_bytes())
        }
        _ => Response::text("404 Not Found", "Không có trang này"),
    }
}

/// File .bat chứa sẵn phần PowerShell, chạy một lần là có đủ máy in đã chọn.
pub fn script(list: &[Arc<Printer>], host: &str, base: &str) -> String {
    let rows: Vec<String> = list
        .iter()
        .map(|p| {
            // Tên máy in Windows không được chứa dấu phẩy và gạch chéo ngược.
            let n: String = format!("{} ({host})", p.caps.name).chars().filter(|c| !c.is_control()).collect();
            let n = n.replace([',', '\\', '!'], " ");
            // Chuỗi nháy đơn của PowerShell: nhân đôi mọi kiểu nháy đơn.
            let n = ["'", "\u{2018}", "\u{2019}", "\u{201A}", "\u{201B}"].iter().fold(n, |n, c| n.replace(c, &c.repeat(2)));
            format!("  @{{ id = '{}'; ten = '{n}' }}", p.id)
        })
        .collect();
    include_str!("../assets/client.bat").replace("\r\n", "\n").replace("@@BASE@@", base).replace("@@LIST@@", &rows.join("\n")).replace('\n', "\r\n")
}

/// Khổ giấy mặc định: nhãn ngắn, và có phải giấy cuộn/tem không.
fn paper_label(c: &Caps) -> (String, bool) {
    let p = &c.papers[c.default_paper];
    let mm = |v: i32| (v as f64 / 100.0).round() as i32;
    let std = p.key.split('_').nth(1).filter(|_| !p.key.starts_with("custom"));
    match std {
        Some(s) => (if s.len() <= 2 { s.to_uppercase() } else { s[..1].to_uppercase() + &s[1..] }, false),
        None if p.w <= 11200 && p.h >= 12000 => (format!("Cuộn {} mm", mm(p.w)), true),
        None => (format!("{} × {} mm", mm(p.w), mm(p.h)), p.w <= 11200),
    }
}

fn state(s: &Server) -> String {
    let list = s.printers.lock().unwrap_or_else(|e| e.into_inner()).clone();
    let jobs = s.jobs.lock().unwrap_or_else(|e| e.into_inner());
    let ps: Vec<String> = list
        .iter()
        .map(|p| {
            let st = s.status(&p.caps.name);
            let (paper, roll) = paper_label(&p.caps);
            let kind = st.as_ref().map_or("wait", |s| if s.stopped { "bad" } else if s.reasons.is_empty() { "ok" } else { "warn" });
            let d = &p.caps.papers[p.caps.default_paper];
            format!(
                "{{\"id\":{},\"name\":{},\"driver\":{},\"paper\":{},\"roll\":{roll},\"w\":{},\"h\":{},\"color\":{},\"duplex\":{},\"def\":{},\"st\":\"{kind}\",\"text\":{},\"queue\":{}}}",
                js(&p.id), js(&p.caps.name), js(&p.caps.driver), js(&paper), d.w / 100, d.h / 100, p.caps.color, p.caps.duplex, p.caps.is_default,
                js(st.as_ref().map_or("Đang kiểm tra", |s| s.text)),
                jobs.iter().filter(|j| j.printer == p.id && j.state < 7).count()
            )
        })
        .collect();
    let js_jobs: Vec<String> = jobs
        .iter()
        .rev()
        .take(20)
        .map(|j| {
            let kind = match j.state { 9 => "ok", 8 => "bad", 7 => "off", _ => "run" };
            format!(
                "{{\"ago\":{},\"printer\":{},\"st\":\"{kind}\",\"text\":{},\"msg\":{},\"pages\":{}}}",
                j.created.elapsed().unwrap_or_default().as_secs(), js(&j.printer_name), js(state_text(j.state)), js(&j.message), j.pages
            )
        })
        .collect();
    format!(
        "{{\"host\":{},\"ready\":{},\"printers\":[{}],\"jobs\":[{}]}}",
        js(&s.host), s.scanned.load(Ordering::Relaxed), ps.join(","), js_jobs.join(",")
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::backend::paper;

    fn printer(name: &str) -> Arc<Printer> {
        let caps = Caps {
            name: name.into(), driver: String::new(), location: String::new(), color: false, duplex: false, dpi: 300,
            papers: vec![paper(8000, 327600, 1)], default_paper: 0, margins: [100; 4], is_default: false, is_virtual: false,
        };
        Arc::new(Printer { id: crate::server::slug(name), caps, uuid: String::new() })
    }

    #[test]
    fn host_la_khong_lot_vao_bat() {
        assert!(host_ok("192.168.1.10:631") && host_ok("quay-1.local"));
        for h in ["a'b", "a b", "x\"&calc", "", "a%b", "[::1]"] {
            assert!(!host_ok(h), "{h}");
        }
    }
    #[test]
    fn ten_may_in_co_nhay_van_an_toan() {
        let t = script(&[printer("A' ; calc #\nB"), printer("Bếp")], "Q1", "1.2.3.4:631");
        assert!(t.contains("@{ id = 'a-calc-b'; ten = 'A'' ; calc #B (Q1)' }\r\n  @{ id = 'bep'; ten = 'Bếp (Q1)' }"));
        assert!(!t.contains("@@"));
    }
    #[test]
    fn json_va_kho_giay() {
        assert_eq!(js("a\"</script>\n"), "\"a\\\"\\u003c/script\\u003e\\u000a\"");
        assert_eq!(paper_label(&printer("x").caps), ("Cuộn 80 mm".into(), true));
    }
}
