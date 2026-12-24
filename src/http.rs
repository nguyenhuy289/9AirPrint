//! HTTP/1.1 tối giản: đủ cho IPP (chunked, 100-continue, keep-alive) và trang web nhỏ.
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, TcpStream};
use std::time::Duration;

pub struct Request {
    pub method: String,
    pub path: String,
    pub host: String,
    pub ctype: String,
}

pub struct Response {
    pub status: &'static str,
    pub ctype: &'static str,
    pub body: Vec<u8>,
    pub extra: String,
}

impl Response {
    pub fn new(status: &'static str, ctype: &'static str, body: Vec<u8>) -> Self {
        Response { status, ctype, body, extra: String::new() }
    }
    pub fn text(status: &'static str, t: &str) -> Self {
        Response::new(status, "text/plain; charset=utf-8", t.as_bytes().to_vec())
    }
}

enum Kind {
    Len(u64),
    Chunked { left: u64, first: bool, end: bool },
}

pub struct Body<'a> {
    r: &'a mut BufReader<TcpStream>,
    w: &'a mut TcpStream,
    kind: Kind,
    /// Máy khách đang chờ "100 Continue" mới gửi thân.
    expect: bool,
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

fn line(r: &mut BufReader<TcpStream>) -> io::Result<Option<String>> {
    let mut v = vec![];
    r.by_ref().take(16_384).read_until(b'\n', &mut v)?;
    if v.is_empty() {
        return Ok(None);
    }
    if v.pop() != Some(b'\n') {
        return Err(bad("Dòng HTTP quá dài hoặc bị cắt"));
    }
    if v.last() == Some(&b'\r') {
        v.pop();
    }
    Ok(Some(String::from_utf8_lossy(&v).into_owned()))
}

impl Read for Body<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if std::mem::replace(&mut self.expect, false) {
            self.w.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")?;
        }
        if out.is_empty() {
            return Ok(0);
        }
        match &mut self.kind {
            Kind::Len(left) => {
                if *left == 0 {
                    return Ok(0);
                }
                let n = (out.len() as u64).min(*left) as usize;
                let n = self.r.read(&mut out[..n])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= n as u64;
                Ok(n)
            }
            Kind::Chunked { left, first, end } => {
                if *end {
                    return Ok(0);
                }
                if *left == 0 {
                    if !std::mem::replace(first, false) {
                        line(self.r)?;
                    }
                    let l = line(self.r)?.ok_or(io::ErrorKind::UnexpectedEof)?;
                    *left = u64::from_str_radix(l.split(';').next().unwrap_or("").trim(), 16)
                        .map_err(|_| bad("Cỡ chunk sai"))?;
                    if *left == 0 {
                        while line(self.r)?.is_some_and(|l| !l.is_empty()) {}
                        *end = true;
                        return Ok(0);
                    }
                }
                let n = (out.len() as u64).min(*left) as usize;
                let n = self.r.read(&mut out[..n])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= n as u64;
                Ok(n)
            }
        }
    }
}

/// Chỉ phục vụ mạng nội bộ, để lỡ mở cổng ra Internet cũng không ai in được.
pub fn is_local(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => {
            let o = a.octets();
            // 100.64/10 gồm Tailscale và CGNAT nội bộ.
            a.is_private() || a.is_loopback() || a.is_link_local() || (o[0] == 100 && (o[1] & 0xC0) == 64)
        }
        IpAddr::V6(a) => a.to_ipv4_mapped().map_or(a.is_loopback(), |v| is_local(v.into())),
    }
}

/// Phục vụ một kết nối cho tới khi máy khách đóng.
pub fn serve(s: TcpStream, handle: impl Fn(&Request, &mut Body) -> Response) -> io::Result<()> {
    s.set_nodelay(true)?;
    s.set_read_timeout(Some(Duration::from_secs(60)))?;
    s.set_write_timeout(Some(Duration::from_secs(60)))?;
    let mut w = s.try_clone()?;
    let mut w2 = s.try_clone()?;
    let mut r = BufReader::with_capacity(64 * 1024, s);
    loop {
        let Some(first) = line(&mut r)? else { return Ok(()) };
        if first.is_empty() {
            continue;
        }
        let mut it = first.split_whitespace();
        let (method, target, ver) = (it.next().unwrap_or(""), it.next().unwrap_or("/"), it.next().unwrap_or(""));
        // Đường dẫn có thể ở dạng tuyệt đối: http://host/path
        let path = match target.find("://") {
            Some(i) => target[i + 3..].find('/').map_or("/", |j| &target[i + 3 + j..]),
            None => target,
        };
        let mut q = Request { method: method.into(), path: path.into(), host: String::new(), ctype: String::new() };
        let (mut len, mut chunked, mut expect, mut keep) = (0u64, false, false, ver == "HTTP/1.1");
        for i in 0.. {
            let l = line(&mut r)?.ok_or(io::ErrorKind::UnexpectedEof)?;
            if l.is_empty() {
                break;
            }
            if i > 100 {
                return Err(bad("Quá nhiều header"));
            }
            let Some((k, v)) = l.split_once(':') else { continue };
            let v = v.trim();
            match k.to_ascii_lowercase().as_str() {
                "host" => q.host = v.into(),
                "content-type" => q.ctype = v.split(';').next().unwrap_or("").trim().to_ascii_lowercase(),
                "content-length" => len = v.parse().map_err(|_| bad("Content-Length sai"))?,
                "transfer-encoding" => chunked = v.to_ascii_lowercase().contains("chunked"),
                "expect" => expect = v.eq_ignore_ascii_case("100-continue"),
                "connection" => {
                    let v = v.to_ascii_lowercase();
                    keep = if v.contains("close") { false } else { keep || v.contains("keep-alive") };
                }
                _ => {}
            }
        }
        let kind = if chunked { Kind::Chunked { left: 0, first: true, end: false } } else { Kind::Len(len) };
        let mut body = Body { r: &mut r, w: &mut w2, kind, expect: expect && (chunked || len > 0) };
        let res = handle(&q, &mut body);
        // Thân chưa đọc hết thì phải đọc bỏ, nếu không yêu cầu sau sẽ lệch.
        if body.expect || io::copy(&mut body.by_ref().take(64 << 20), &mut io::sink()).map_or(true, |n| n == 64 << 20) {
            keep = false;
        }
        let head = format!(
            "HTTP/1.1 {}\r\nContent-Type: {}\r\nContent-Length: {}\r\nServer: 9AirPrint IPP/2.0\r\nCache-Control: no-store\r\n{}Connection: {}\r\n\r\n",
            res.status, res.ctype, res.body.len(), res.extra, if keep { "keep-alive" } else { "close" }
        );
        let mut out = head.into_bytes();
        if q.method != "HEAD" {
            out.extend(&res.body);
        }
        w.write_all(&out)?;
        if !keep {
            return Ok(());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn chi_nhan_mang_noi_bo() {
        for (ip, ok) in [("192.168.1.5", true), ("10.99.0.2", true), ("127.0.0.1", true), ("172.20.1.1", true), ("8.8.8.8", false), ("172.32.0.1", false), ("::1", true), ("2001:db8::1", false)] {
            assert_eq!(is_local(ip.parse().unwrap()), ok, "{ip}");
        }
    }
}
