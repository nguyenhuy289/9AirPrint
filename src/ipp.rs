//! Mã hoá và giải mã thông điệp IPP (RFC 8010).
use std::io::{self, Read};

pub const G_OPERATION: u8 = 1;
pub const G_JOB: u8 = 2;
pub const G_PRINTER: u8 = 4;

pub const T_INT: u8 = 0x21;
pub const T_ENUM: u8 = 0x23;
pub const T_OCTET: u8 = 0x30;
pub const T_TEXT: u8 = 0x41;
pub const T_NAME: u8 = 0x42;
pub const T_KEYWORD: u8 = 0x44;
pub const T_URI: u8 = 0x45;
pub const T_CHARSET: u8 = 0x47;
pub const T_LANG: u8 = 0x48;
pub const T_MIME: u8 = 0x49;

#[derive(Clone, Debug, PartialEq)]
pub enum Val {
    Int(u8, i32),
    Bool(bool),
    Str(u8, String),
    Range(i32, i32),
    /// Điểm trên inch, ngang và dọc.
    Res(i32, i32),
    Date([u8; 11]),
    Col(Vec<Attr>),
    /// Giá trị ngoài băng: no-value, unknown…
    None(u8),
    Raw(u8, Vec<u8>),
}

#[derive(Clone, Debug, PartialEq)]
pub struct Attr {
    pub name: String,
    pub vals: Vec<Val>,
}

pub type Attrs = Vec<Attr>;

pub struct Message {
    pub version: (u8, u8),
    pub code: u16,
    pub id: i32,
    pub groups: Vec<(u8, Attrs)>,
}

impl Val {
    pub fn str(&self) -> Option<&str> {
        match self {
            Val::Str(_, s) => Some(s),
            _ => None,
        }
    }
    pub fn int(&self) -> Option<i32> {
        match self {
            Val::Int(_, i) => Some(*i),
            _ => None,
        }
    }
}

pub fn get<'a>(a: &'a [Attr], name: &str) -> Option<&'a Val> {
    a.iter().find(|x| x.name == name)?.vals.first()
}

fn bad(m: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m.to_string())
}

struct Rd<'a, R: Read> {
    r: &'a mut R,
    left: usize,
}

impl<R: Read> Rd<'_, R> {
    fn bytes(&mut self, n: usize) -> io::Result<Vec<u8>> {
        // Phần thuộc tính của một lệnh in thật chỉ vài KB; chặn dữ liệu cố ý phình to.
        self.left = self.left.checked_sub(n).ok_or_else(|| bad("Thông điệp IPP quá lớn"))?;
        let mut v = vec![0; n];
        self.r.read_exact(&mut v)?;
        Ok(v)
    }
    fn u8(&mut self) -> io::Result<u8> {
        Ok(self.bytes(1)?[0])
    }
    fn u16(&mut self) -> io::Result<u16> {
        let b = self.bytes(2)?;
        Ok(u16::from_be_bytes([b[0], b[1]]))
    }
    fn field(&mut self) -> io::Result<Vec<u8>> {
        let n = self.u16()? as usize;
        self.bytes(n)
    }
    fn text(&mut self) -> io::Result<String> {
        Ok(String::from_utf8_lossy(&self.field()?).into_owned())
    }

    fn value(&mut self, tag: u8, depth: u8) -> io::Result<Val> {
        let b = self.field()?;
        let i = |o: usize| b.get(o..o + 4).map(|x| i32::from_be_bytes([x[0], x[1], x[2], x[3]]));
        let e = || bad("Giá trị IPP sai độ dài");
        Ok(match tag {
            0x10..=0x1F => Val::None(tag),
            0x21 | 0x23 => Val::Int(tag, i(0).ok_or_else(e)?),
            0x22 => Val::Bool(*b.first().ok_or_else(e)? != 0),
            0x31 => Val::Date(b.try_into().map_err(|_| e())?),
            0x32 => Val::Res(i(0).ok_or_else(e)?, i(4).ok_or_else(e)?),
            0x33 => Val::Range(i(0).ok_or_else(e)?, i(4).ok_or_else(e)?),
            0x34 => self.collection(depth + 1)?,
            0x35 | 0x36 => {
                // text/name kèm ngôn ngữ: bỏ phần ngôn ngữ, giữ phần chữ.
                let l = u16::from_be_bytes([*b.first().ok_or_else(e)?, *b.get(1).ok_or_else(e)?]) as usize;
                let s = b.get(l + 4..).ok_or_else(e)?;
                Val::Str(if tag == 0x35 { T_TEXT } else { T_NAME }, String::from_utf8_lossy(s).into_owned())
            }
            0x40..=0x5F => Val::Str(tag, String::from_utf8_lossy(&b).into_owned()),
            _ => Val::Raw(tag, b),
        })
    }

    fn collection(&mut self, depth: u8) -> io::Result<Val> {
        if depth > 6 {
            return Err(bad("Collection IPP lồng quá sâu"));
        }
        let mut out: Attrs = vec![];
        loop {
            let tag = self.u8()?;
            self.field()?; // tên luôn rỗng
            match tag {
                0x37 => {
                    self.field()?;
                    return Ok(Val::Col(out));
                }
                0x4A => {
                    let name = self.text()?;
                    out.push(Attr { name, vals: vec![] });
                }
                _ => {
                    let v = self.value(tag, depth)?;
                    out.last_mut().ok_or_else(|| bad("Collection IPP thiếu tên"))?.vals.push(v);
                }
            }
        }
    }
}

impl Message {
    /// Đọc đúng phần IPP, chừa lại dữ liệu tài liệu phía sau trong `r`.
    pub fn read(r: &mut impl Read) -> io::Result<Message> {
        let mut r = Rd { r, left: 1 << 20 };
        let version = (r.u8()?, r.u8()?);
        let code = r.u16()?;
        let id = r.bytes(4)?;
        let id = i32::from_be_bytes([id[0], id[1], id[2], id[3]]);
        let mut groups: Vec<(u8, Attrs)> = vec![];
        loop {
            let tag = r.u8()?;
            match tag {
                3 => break,
                0..=0x0F => groups.push((tag, vec![])),
                _ => {
                    let name = r.text()?;
                    let v = r.value(tag, 0)?;
                    let g = &mut groups.last_mut().ok_or_else(|| bad("Thuộc tính IPP ngoài nhóm"))?.1;
                    if name.is_empty() {
                        g.last_mut().ok_or_else(|| bad("Giá trị IPP thiếu tên"))?.vals.push(v);
                    } else {
                        g.push(Attr { name, vals: vec![v] });
                    }
                }
            }
        }
        Ok(Message { version, code, id, groups })
    }

    pub fn group(&self, tag: u8) -> &[Attr] {
        self.groups.iter().find(|g| g.0 == tag).map_or(&[], |g| &g.1)
    }

    pub fn write(&self) -> Vec<u8> {
        let mut o = vec![self.version.0, self.version.1];
        o.extend(self.code.to_be_bytes());
        o.extend(self.id.to_be_bytes());
        for (t, attrs) in &self.groups {
            o.push(*t);
            for a in attrs {
                let mut name = a.name.as_str();
                for v in &a.vals {
                    put(&mut o, name, v);
                    name = "";
                }
            }
        }
        o.push(3);
        o
    }
}

fn field(o: &mut Vec<u8>, b: &[u8]) {
    let b = &b[..b.len().min(u16::MAX as usize)];
    o.extend((b.len() as u16).to_be_bytes());
    o.extend(b);
}

fn put(o: &mut Vec<u8>, name: &str, v: &Val) {
    let (tag, body): (u8, Vec<u8>) = match v {
        Val::Int(t, i) => (*t, i.to_be_bytes().into()),
        Val::Bool(b) => (0x22, vec![*b as u8]),
        Val::Str(t, s) => (*t, s.as_bytes().into()),
        Val::Range(a, b) => (0x33, [a.to_be_bytes(), b.to_be_bytes()].concat()),
        Val::Res(x, y) => (0x32, [&x.to_be_bytes()[..], &y.to_be_bytes(), &[3]].concat()),
        Val::Date(d) => (0x31, d.to_vec()),
        Val::None(t) => (*t, vec![]),
        Val::Raw(t, b) => (*t, b.clone()),
        Val::Col(members) => {
            o.push(0x34);
            field(o, name.as_bytes());
            field(o, &[]);
            for m in members {
                o.push(0x4A);
                field(o, &[]);
                field(o, m.name.as_bytes());
                m.vals.iter().for_each(|v| put(o, "", v));
            }
            o.push(0x37);
            field(o, &[]);
            field(o, &[]);
            return;
        }
    };
    o.push(tag);
    field(o, name.as_bytes());
    field(o, &body);
}

/// Dựng nhanh danh sách thuộc tính.
#[derive(Default)]
pub struct B(pub Attrs);

impl B {
    pub fn vals(&mut self, n: &str, v: Vec<Val>) -> &mut Self {
        if !v.is_empty() {
            self.0.push(Attr { name: n.into(), vals: v });
        }
        self
    }
    pub fn s(&mut self, tag: u8, n: &str, v: &[&str]) -> &mut Self {
        self.vals(n, v.iter().map(|s| Val::Str(tag, s.to_string())).collect())
    }
    pub fn kw(&mut self, n: &str, v: &[&str]) -> &mut Self {
        self.s(T_KEYWORD, n, v)
    }
    pub fn int(&mut self, n: &str, v: &[i32]) -> &mut Self {
        self.vals(n, v.iter().map(|i| Val::Int(T_INT, *i)).collect())
    }
    pub fn en(&mut self, n: &str, v: &[i32]) -> &mut Self {
        self.vals(n, v.iter().map(|i| Val::Int(T_ENUM, *i)).collect())
    }
    pub fn b(&mut self, n: &str, v: bool) -> &mut Self {
        self.vals(n, vec![Val::Bool(v)])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ghi_roi_doc_lai_giong_nhau() {
        let mut col = B::default();
        col.int("x-dimension", &[21000]).int("y-dimension", &[29700]);
        let mut a = B::default();
        a.s(T_CHARSET, "attributes-charset", &["utf-8"])
            .kw("sides", &["one-sided", "two-sided-long-edge"])
            .b("ok", true)
            .vals("size", vec![Val::Col(col.0.clone()), Val::Col(col.0)])
            .vals("r", vec![Val::Range(1, 99)])
            .vals("p", vec![Val::Res(300, 600)]);
        let m = Message { version: (2, 0), code: 11, id: 7, groups: vec![(1, a.0)] };
        let mut raw = m.write();
        raw.extend(b"TAILIEU");
        let mut r = &raw[..];
        let n = Message::read(&mut r).unwrap();
        assert_eq!(n.groups, m.groups);
        assert_eq!((n.code, n.id), (11, 7));
        assert_eq!(r, b"TAILIEU");
    }
    #[test]
    fn du_lieu_hong_bao_loi_khong_sap() {
        for raw in [&b"\x02\x00\x00\x0b\0\0\0\x01\x01\x47\xff\xff"[..], b"", b"\x02\0\0\x0b\0\0\0\x01\x44\0\x01a\0\0"] {
            assert!(Message::read(&mut &raw[..]).is_err());
        }
    }
}
