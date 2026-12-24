//! Giải mã trang in: PWG Raster, Apple URF và JPEG, đọc từng dòng để ít tốn RAM.
use std::io::{self, Read};

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Page {
    pub w: u32,
    pub h: u32,
    pub dpi: (f64, f64),
    /// true: BGR 24 bit; false: xám 8 bit.
    pub color: bool,
    /// Số bản ghi trong đầu trang (0 = không nói).
    pub copies: u32,
}

impl Page {
    pub fn row_len(&self) -> usize {
        self.w as usize * if self.color { 3 } else { 1 }
    }
}

pub trait Pages {
    fn next_page(&mut self) -> io::Result<Option<Page>>;
    /// Đọc dòng kế tiếp vào `out` (dài `row_len`).
    fn row(&mut self, out: &mut [u8]) -> io::Result<()>;
}

fn bad(m: String) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, m)
}

#[derive(Clone, Copy, PartialEq)]
enum Px {
    Gray,
    /// 255 là đen.
    Black,
    /// 1 bit, 1 là đen.
    Bit,
    Rgb,
}

pub struct Raster<R: Read> {
    r: R,
    urf: bool,
    px: Px,
    page: Option<Page>,
    line: Vec<u8>,
    repeat: u32,
    rows_left: u32,
}

/// Nhận dạng định dạng theo nội dung, không tin tên định dạng máy khách khai.
pub fn open<R: Read + 'static>(mut r: R) -> io::Result<Box<dyn Pages>> {
    let mut m = [0u8; 4];
    r.read_exact(&mut m)?;
    match &m {
        b"RaS2" => Ok(Box::new(Raster::new(r, false))),
        b"UNIR" => {
            let mut rest = [0u8; 8]; // "AST\0" + số trang
            r.read_exact(&mut rest)?;
            if &rest[..4] != b"AST\0" {
                return Err(bad("Đầu file URF không đúng".into()));
            }
            Ok(Box::new(Raster::new(r, true)))
        }
        [0xFF, 0xD8, 0xFF, _] => {
            let mut all = m.to_vec();
            r.read_to_end(&mut all)?;
            Ok(Box::new(Jpeg::new(all)?))
        }
        b"%PDF" => Err(bad("Máy khách gửi PDF, máy chủ này chỉ nhận PWG Raster, URF và JPEG".into())),
        _ => Err(bad(format!("Không nhận ra định dạng tài liệu ({m:02X?})"))),
    }
}

impl<R: Read> Raster<R> {
    fn new(r: R, urf: bool) -> Self {
        Raster { r, urf, px: Px::Gray, page: None, line: vec![], repeat: 0, rows_left: 0 }
    }

    /// Bung một dòng nén kiểu PackBits theo điểm ảnh.
    fn unpack(&mut self) -> io::Result<()> {
        let n = if self.px == Px::Rgb { 3 } else { 1 };
        let len = self.line.len();
        let mut at = 0;
        while at < len {
            let mut c = [0u8];
            self.r.read_exact(&mut c)?;
            let c = c[0] as usize;
            if c == 128 {
                let white = if self.px == Px::Rgb || self.px == Px::Gray { 255 } else { 0 };
                self.line[at..].fill(white);
                return Ok(());
            }
            if c < 128 {
                let end = at + (c + 1) * n;
                if end > len {
                    return Err(bad("Dòng ảnh dài quá khổ".into()));
                }
                let mut p = [0u8; 3];
                self.r.read_exact(&mut p[..n])?;
                self.line[at..end].chunks_exact_mut(n).for_each(|d| d.copy_from_slice(&p[..n]));
                at = end;
            } else {
                let end = at + (257 - c) * n;
                if end > len {
                    return Err(bad("Dòng ảnh dài quá khổ".into()));
                }
                self.r.read_exact(&mut self.line[at..end])?;
                at = end;
            }
        }
        Ok(())
    }
}

impl<R: Read> Pages for Raster<R> {
    fn next_page(&mut self) -> io::Result<Option<Page>> {
        // Bỏ nốt phần chưa đọc của trang trước để không lệch dữ liệu.
        if let Some(p) = self.page {
            let mut skip = vec![0; p.row_len()];
            while self.rows_left > 0 {
                self.row(&mut skip)?;
            }
        }
        let mut h = vec![0u8; if self.urf { 32 } else { 1796 }];
        match self.r.read(&mut h[..1])? {
            0 => return Ok(None),
            _ => self.r.read_exact(&mut h[1..])?,
        }
        let u = |o: usize| u32::from_be_bytes([h[o], h[o + 1], h[o + 2], h[o + 3]]);
        let (w, ht, dx, dy, stride, copies);
        if self.urf {
            (w, ht, dx, dy, copies) = (u(12), u(16), u(20), u(20), 0);
            self.px = match (h[0], h[1]) {
                (8, _) => Px::Gray,
                (24, _) => Px::Rgb,
                (b, c) => return Err(bad(format!("URF {b} bit, hệ màu {c} chưa hỗ trợ"))),
            };
            stride = w as u64 * if self.px == Px::Rgb { 3 } else { 1 };
        } else {
            (w, ht, dx, dy, copies) = (u(372), u(376), u(276), u(280), u(340));
            self.px = match (u(388), u(400)) {
                (8, 0 | 18) => Px::Gray,
                (8, 3) => Px::Black,
                (1, _) => Px::Bit,
                (24, 1 | 19 | 20) => Px::Rgb,
                (b, c) => return Err(bad(format!("PWG Raster {b} bit, hệ màu {c} chưa hỗ trợ"))),
            };
            stride = u(392) as u64;
        }
        let min = match self.px {
            Px::Rgb => w as u64 * 3,
            Px::Bit => (w as u64).div_ceil(8),
            _ => w as u64,
        };
        if w == 0 || ht == 0 || w > 60_000 || ht > 200_000 || stride < min || stride > min + 64 || dx == 0 || dy == 0 {
            return Err(bad(format!("Kích thước trang vô lý: {w}x{ht}, {dx} dpi")));
        }
        self.line = vec![0; stride as usize];
        self.repeat = 0;
        self.rows_left = ht;
        self.page = Some(Page { w, h: ht, dpi: (dx as f64, dy as f64), color: self.px == Px::Rgb, copies });
        Ok(self.page)
    }

    fn row(&mut self, out: &mut [u8]) -> io::Result<()> {
        if self.rows_left == 0 {
            return Err(bad("Đọc quá cuối trang".into()));
        }
        if self.repeat == 0 {
            let mut c = [0u8];
            self.r.read_exact(&mut c)?;
            self.repeat = c[0] as u32 + 1;
            self.unpack()?;
        }
        self.repeat -= 1;
        self.rows_left -= 1;
        match self.px {
            Px::Gray => out.copy_from_slice(&self.line[..out.len()]),
            Px::Black => out.iter_mut().zip(&self.line).for_each(|(d, s)| *d = 255 - s),
            Px::Bit => {
                out.iter_mut().enumerate().for_each(|(i, d)| *d = if self.line[i / 8] & (128 >> (i % 8)) != 0 { 0 } else { 255 })
            }
            Px::Rgb => out.chunks_exact_mut(3).zip(self.line.chunks_exact(3)).for_each(|(d, s)| {
                d[0] = s[2];
                d[1] = s[1];
                d[2] = s[0];
            }),
        }
        Ok(())
    }
}

/// Ảnh JPEG coi như một trang; dpi = 0 nghĩa là "phóng cho vừa giấy".
struct Jpeg {
    px: Vec<u8>,
    w: usize,
    h: usize,
    at: usize,
    done: bool,
}

impl Jpeg {
    fn new(data: Vec<u8>) -> io::Result<Jpeg> {
        use zune_core::{bytestream::ZCursor, colorspace::ColorSpace, options::DecoderOptions};
        let o = DecoderOptions::default()
            .set_max_width(20_000)
            .set_max_height(20_000)
            .jpeg_set_out_colorspace(ColorSpace::RGB);
        let mut d = zune_jpeg::JpegDecoder::new_with_options(ZCursor::new(data), o);
        let rgb = d.decode().map_err(|e| bad(format!("Ảnh JPEG lỗi: {e:?}")))?;
        let (w, h) = d.dimensions().ok_or_else(|| bad("Ảnh JPEG không có kích thước".into()))?;
        // Ảnh ngang thì xoay 90 độ cho hợp khổ giấy dọc.
        let turn = w > h;
        let (ow, oh) = if turn { (h, w) } else { (w, h) };
        let mut px = vec![0u8; w * h * 3];
        for y in 0..oh {
            for x in 0..ow {
                let s = if turn { ((h - 1 - x) * w + y) * 3 } else { (y * w + x) * 3 };
                let t = (y * ow + x) * 3;
                (px[t], px[t + 1], px[t + 2]) = (rgb[s + 2], rgb[s + 1], rgb[s]);
            }
        }
        Ok(Jpeg { px, w: ow, h: oh, at: 0, done: false })
    }
}

impl Pages for Jpeg {
    fn next_page(&mut self) -> io::Result<Option<Page>> {
        if std::mem::replace(&mut self.done, true) {
            return Ok(None);
        }
        Ok(Some(Page { w: self.w as u32, h: self.h as u32, dpi: (0.0, 0.0), color: true, copies: 0 }))
    }
    fn row(&mut self, out: &mut [u8]) -> io::Result<()> {
        let e = self.at + out.len();
        out.copy_from_slice(self.px.get(self.at..e).ok_or_else(|| bad("Đọc quá cuối ảnh".into()))?);
        self.at = e;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pwg(w: u32, h: u32, bpp: u32, cs: u32, stride: u32, body: &[u8]) -> Vec<u8> {
        let mut p = vec![0u8; 1796];
        for (o, v) in [(276, 300u32), (280, 300), (340, 2), (372, w), (376, h), (384, 8), (388, bpp), (392, stride), (400, cs)] {
            p[o..o + 4].copy_from_slice(&v.to_be_bytes());
        }
        [&b"RaS2"[..], &p, body].concat()
    }

    #[test]
    fn pwg_mau_va_lap_dong() {
        // 1 dòng lặp 2 lần: 2 điểm đỏ, 2 điểm khác nhau
        let d = pwg(4, 2, 24, 19, 12, &[1, 1, 255, 0, 0, 255, 1, 2, 3, 4, 5, 6]);
        let mut r = open(io::Cursor::new(d)).unwrap();
        let p = r.next_page().unwrap().unwrap();
        assert_eq!((p.w, p.h, p.color, p.copies), (4, 2, true, 2));
        let mut o = vec![0; 12];
        for _ in 0..2 {
            r.row(&mut o).unwrap();
            assert_eq!(o, [0, 0, 255, 0, 0, 255, 3, 2, 1, 6, 5, 4]);
        }
        assert!(r.next_page().unwrap().is_none());
    }
    #[test]
    fn pwg_den_trang_1_bit() {
        let d = pwg(10, 1, 1, 3, 2, &[0, 255, 0b1010_0000, 0b0100_0000]);
        let mut r = open(io::Cursor::new(d)).unwrap();
        r.next_page().unwrap();
        let mut o = vec![0; 10];
        r.row(&mut o).unwrap();
        assert_eq!(o, [0, 255, 0, 255, 255, 255, 255, 255, 255, 0]);
    }
    #[test]
    fn urf_dien_trang_phan_con_lai() {
        let mut h = vec![0u8; 32];
        h[0] = 8;
        h[12..16].copy_from_slice(&6u32.to_be_bytes());
        h[16..20].copy_from_slice(&1u32.to_be_bytes());
        h[20..24].copy_from_slice(&600u32.to_be_bytes());
        let d = [&b"UNIRAST\0\0\0\0\x01"[..], &h, &[0, 1, 7, 128]].concat();
        let mut r = open(io::Cursor::new(d)).unwrap();
        assert_eq!(r.next_page().unwrap().unwrap().dpi, (600.0, 600.0));
        let mut o = vec![0; 6];
        r.row(&mut o).unwrap();
        assert_eq!(o, [7, 7, 255, 255, 255, 255]);
    }
    #[test]
    fn du_lieu_hong_bao_loi() {
        assert!(open(io::Cursor::new(b"%PDF-1.7".to_vec())).is_err());
        let d = pwg(4, 1, 24, 19, 12, &[0, 127, 1, 1, 1]); // lặp vượt khổ
        let mut r = open(io::Cursor::new(d)).unwrap();
        r.next_page().unwrap();
        assert!(r.row(&mut [0; 12]).is_err());
        let mut r = open(io::Cursor::new(pwg(4_000_000, 1, 24, 19, 12, &[]))).unwrap();
        assert!(r.next_page().is_err());
    }
}
