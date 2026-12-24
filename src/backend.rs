//! Khả năng của máy in và phần in thật (GDI trên Windows, ghi ảnh ra file khi thử nghiệm trên hệ khác).
#[cfg(not(windows))]
use crate::raster::Pages;
#[cfg(not(windows))]
use std::sync::atomic::AtomicBool;

/// Đơn vị kích thước: 1/100 mm.
#[derive(Clone, Debug, PartialEq)]
pub struct Paper {
    pub key: String,
    pub w: i32,
    pub h: i32,
    /// Mã khổ giấy của driver Windows.
    pub code: i16,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Caps {
    pub name: String,
    pub driver: String,
    pub location: String,
    pub color: bool,
    pub duplex: bool,
    pub dpi: i32,
    pub papers: Vec<Paper>,
    pub default_paper: usize,
    /// Trái, trên, phải, dưới.
    pub margins: [i32; 4],
    pub is_default: bool,
    /// Máy in ảo (PDF, XPS, Fax…), mặc định không chia sẻ.
    pub is_virtual: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Opts {
    pub title: String,
    pub user: String,
    pub copies: i32,
    /// None: theo mặc định của driver.
    pub sides: Option<Sides>,
    #[cfg_attr(not(windows), allow(dead_code))]
    pub color: Option<bool>,
    /// Khổ giấy yêu cầu (rộng, cao).
    pub size: Option<(i32, i32)>,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Sides {
    One,
    LongEdge,
    ShortEdge,
}

#[derive(Clone, Debug, Default)]
pub struct Status {
    pub stopped: bool,
    pub reasons: Vec<&'static str>,
    pub text: &'static str,
}

const KNOWN: &[(&str, i32, i32)] = &[
    ("iso_a4_210x297mm", 21000, 29700),
    ("iso_a5_148x210mm", 14800, 21000),
    ("iso_a3_297x420mm", 29700, 42000),
    ("iso_a6_105x148mm", 10500, 14800),
    ("jis_b5_182x257mm", 18200, 25700),
    ("iso_b5_176x250mm", 17600, 25000),
    ("na_letter_8.5x11in", 21590, 27940),
    ("na_legal_8.5x14in", 21590, 35560),
];

/// Tên khổ giấy theo chuẩn PWG 5101.1 và kích thước chuẩn hoá.
pub fn paper(w: i32, h: i32, code: i16) -> Paper {
    for &(k, kw, kh) in KNOWN {
        if (kw - w).abs() <= 150 && (kh - h).abs() <= 150 {
            return Paper { key: k.into(), w: kw, h: kh, code };
        }
    }
    let mm = |v: i32| {
        let s = format!("{:.2}", v as f64 / 100.0);
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    };
    let d = format!("{}x{}mm", mm(w), mm(h));
    Paper { key: format!("custom_{d}_{d}"), w, h, code }
}

#[cfg_attr(not(windows), allow(dead_code))]
/// Giữ các khổ thông dụng, khổ mặc định và giấy cuộn/nhãn; bỏ hàng trăm khổ lạ của driver.
pub fn pick_papers(all: Vec<Paper>, default_code: i16) -> (Vec<Paper>, usize) {
    let known = |p: &Paper| KNOWN.iter().position(|k| k.0 == p.key);
    let def = all.iter().find(|p| p.code == default_code).cloned();
    let mut out: Vec<Paper> = vec![];
    let mut sorted = all;
    sorted.sort_by_key(|p| known(p).unwrap_or(99));
    for p in def.iter().chain(&sorted) {
        let keep = Some(p) == def.as_ref() || known(p).is_some() || (p.w <= 11200 && p.w >= 2000);
        if keep && p.h >= 1000 && out.len() < 30 && !out.iter().any(|o| o.key == p.key) {
            out.push(p.clone());
        }
    }
    if out.is_empty() {
        out.push(paper(21000, 29700, 9));
    }
    (out, 0)
}

impl Caps {
    /// Khổ giấy của driver gần nhất với kích thước này (lệch tối đa 5 mm), không kể chiều giấy.
    pub fn match_paper(&self, w: i32, h: i32) -> Option<&Paper> {
        let d = |p: &Paper| (p.w - w).abs().max((p.h - h).abs()).min((p.h - w).abs().max((p.w - h).abs()));
        self.papers.iter().min_by_key(|p| d(p)).filter(|p| d(p) <= 500)
    }
}

pub type PrintResult = Result<u32, String>;

#[cfg(windows)]
pub use crate::gdi::{list, print, status};

#[cfg(not(windows))]
pub use dump::{list, print, status};

/// Máy in giả để thử giao thức trên Linux: ghi mỗi trang thành file ảnh.
#[cfg(not(windows))]
mod dump {
    use super::*;
    use std::io::Write;
    use std::sync::atomic::Ordering;

    pub fn list() -> Vec<Caps> {
        let base = Caps {
            name: "Máy in quầy".into(),
            driver: "Canon LBP2900".into(),
            location: String::new(),
            color: false,
            duplex: false,
            dpi: 600,
            papers: vec![paper(21000, 29700, 9), paper(14800, 21000, 11), paper(21590, 27940, 1)],
            default_paper: 0,
            margins: [500, 500, 500, 500],
            is_default: true,
            is_virtual: false,
        };
        let roll = Caps {
            name: "Bill 80 & bếp".into(),
            driver: "POS-80C".into(),
            dpi: 300,
            papers: vec![paper(8000, 29700, 200)],
            margins: [400, 0, 400, 0],
            is_default: false,
            ..base.clone()
        };
        let color = Caps {
            name: "Epson màu".into(),
            driver: "EPSON L3150".into(),
            color: true,
            duplex: true,
            is_default: false,
            ..base.clone()
        };
        let mut v = vec![base.clone(), roll.clone(), color];
        for (n, d, a4) in [
            ("Bill thu ngân 1", "XP-80C", false), ("Bill thu ngân 2", "XP-80C", false), ("Bếp nóng", "EPSON TM-T82III", false),
            ("Bếp lạnh", "EPSON TM-T82III", false), ("Quầy bar", "XP-80C", false), ("Tầng 2", "POS-80C", false),
            ("Tầng 3", "POS-80C", false), ("Sân vườn", "POS-80C", false), ("Kế toán", "HP LaserJet Pro M404dn", true),
            ("Văn phòng", "Brother HL-L2321D series", true), ("Kho", "HP LaserJet 1020", true), ("Bánh ngọt", "XP-80C", false),
        ] {
            v.push(Caps { name: n.into(), driver: d.into(), is_default: false, ..if a4 { base.clone() } else { roll.clone() } });
        }
        for (i, w) in [(1, 5000), (2, 5000), (3, 3500), (4, 7600), (5, 10000)] {
            v.push(Caps { name: format!("Tem {i}"), driver: "Gprinter GP-3120TL".into(), papers: vec![paper(w, 3000, 1)], ..roll.clone() });
        }
        v
    }

    pub fn status(n: &str) -> Status {
        let bad = |t| Status { stopped: true, reasons: vec!["other-error"], text: t };
        match n {
            "Tầng 3" | "Kho" | "Tem 4" => bad("Offline"),
            "Bếp lạnh" => bad("Hết giấy"),
            _ => Status { text: "Sẵn sàng", ..Default::default() },
        }
    }

    pub fn print(c: &Caps, o: &Opts, open: &mut dyn FnMut() -> Result<Box<dyn Pages>, String>, cancel: &AtomicBool) -> PrintResult {
        let dir = std::env::var("NPS_OUT").unwrap_or("/tmp/nps-out".into());
        std::fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
        let mut n = 0;
        let mut doc = open()?;
        while let Some(p) = doc.next_page().map_err(|e| e.to_string())? {
            n += 1;
            let mut f = std::io::BufWriter::new(
                std::fs::File::create(format!("{dir}/{}-{n}.ppm", crate::server::slug(&c.name))).map_err(|e| e.to_string())?,
            );
            write!(f, "{}\n{} {}\n255\n", if p.color { "P6" } else { "P5" }, p.w, p.h).unwrap();
            let mut row = vec![0; p.row_len()];
            for _ in 0..p.h {
                if cancel.load(Ordering::Relaxed) {
                    return Err("Đã huỷ".into());
                }
                doc.row(&mut row).map_err(|e| e.to_string())?;
                if p.color {
                    row.chunks_exact_mut(3).for_each(|c| c.swap(0, 2));
                }
                f.write_all(&row).unwrap();
            }
        }
        crate::log(&format!("[thử] {} trang, {o:?}", n));
        Ok(n * o.copies.max(1) as u32)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ten_kho_giay() {
        assert_eq!(paper(20990, 29700, 9).key, "iso_a4_210x297mm");
        assert_eq!(paper(8000, 327600, 1).key, "custom_80x3276mm_80x3276mm");
        assert_eq!(paper(7210, 5000, 1).key, "custom_72.1x50mm_72.1x50mm");
    }
    #[test]
    fn chon_kho_giay() {
        let all = vec![paper(21590, 27940, 1), paper(22000, 11000, 27), paper(21000, 29700, 9), paper(8000, 200000, 130)];
        let (p, d) = pick_papers(all, 130);
        assert_eq!(p[d].code, 130);
        assert_eq!(p.iter().map(|p| p.code).collect::<Vec<_>>(), [130, 9, 1]);
    }
}
