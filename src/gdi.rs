//! In qua driver Windows sẵn có bằng GDI nên máy in nào in được trên PC này đều chia sẻ được.
use crate::backend::*;
use crate::raster::{Page, Pages};
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use windows_sys::Win32::Foundation::GetLastError;
use windows_sys::Win32::Graphics::Gdi::*;
use windows_sys::Win32::Graphics::Printing::*;
use windows_sys::Win32::Storage::Xps::*;

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(Some(0)).collect()
}

unsafe fn from_wide(p: *const u16) -> String {
    if p.is_null() {
        return String::new();
    }
    let n = (0..).take_while(|&i| *p.add(i) != 0).count();
    String::from_utf16_lossy(std::slice::from_raw_parts(p, n))
}

/// Bộ đệm căn 8 byte cho các struct mà Windows ghi kèm chuỗi phía sau.
fn buf(n: u32) -> Vec<u64> {
    vec![0; n as usize / 8 + 1]
}

struct Printer(PRINTER_HANDLE);

impl Printer {
    fn open(name: &[u16]) -> Option<Printer> {
        let mut h = unsafe { std::mem::zeroed() };
        (unsafe { OpenPrinterW(name.as_ptr(), &mut h, null()) } != 0).then_some(Printer(h))
    }
    /// DEVMODE mặc định của người dùng, gồm cả phần riêng của driver.
    fn devmode(&self, name: &[u16]) -> Option<Vec<u64>> {
        unsafe {
            let n = DocumentPropertiesW(null_mut(), self.0, name.as_ptr(), null_mut(), null(), 0);
            if n <= 0 {
                return None;
            }
            let mut b = buf(n as u32);
            let ok = DocumentPropertiesW(null_mut(), self.0, name.as_ptr(), b.as_mut_ptr() as _, null(), DM_OUT_BUFFER as _);
            (ok >= 0).then_some(b)
        }
    }
}

impl Drop for Printer {
    fn drop(&mut self) {
        unsafe { ClosePrinter(self.0) };
    }
}

fn dc_cap(name: &[u16], port: &[u16], cap: u32) -> i32 {
    unsafe { DeviceCapabilitiesW(name.as_ptr(), port.as_ptr(), cap as _, null_mut(), null()) }
}

fn dc_list<T: Copy + Default>(name: &[u16], port: &[u16], cap: u32) -> Vec<T> {
    let n = dc_cap(name, port, cap);
    if n <= 0 {
        return vec![];
    }
    let mut v = vec![T::default(); n as usize];
    let got = unsafe { DeviceCapabilitiesW(name.as_ptr(), port.as_ptr(), cap as _, v.as_mut_ptr() as _, null()) };
    v.truncate(got.max(0) as usize);
    v
}

pub fn list() -> Vec<Caps> {
    unsafe {
        let mut n = 0u32;
        GetDefaultPrinterW(null_mut(), &mut n);
        let mut d = vec![0u16; n as usize + 1];
        GetDefaultPrinterW(d.as_mut_ptr(), &mut n);
        let default = from_wide(d.as_ptr());

        let flags = PRINTER_ENUM_LOCAL | PRINTER_ENUM_CONNECTIONS;
        let (mut need, mut count) = (0, 0);
        EnumPrintersW(flags as _, null(), 2, null_mut(), 0, &mut need, &mut count);
        if need == 0 {
            return vec![];
        }
        let mut b = buf(need);
        if EnumPrintersW(flags as _, null(), 2, b.as_mut_ptr() as _, (b.len() * 8) as u32, &mut need, &mut count) == 0 {
            return vec![];
        }
        let infos = std::slice::from_raw_parts(b.as_ptr() as *const PRINTER_INFO_2W, count as usize);
        let raw: Vec<[String; 4]> = infos
            .iter()
            .map(|i| [i.pPrinterName, i.pPortName, i.pDriverName, i.pLocation].map(|p| from_wide(p)))
            .collect();
        // Hỏi driver song song: vài máy in mạng đang tắt có thể trả lời rất chậm.
        std::thread::scope(|s| {
            let d = &default;
            let t: Vec<_> = raw.into_iter().map(|[n, p, dr, l]| s.spawn(move || caps(n, p, dr, l, d))).collect();
            t.into_iter().filter_map(|t| t.join().ok()).collect()
        })
    }
}

unsafe fn caps(name: String, port: String, driver: String, location: String, default: &str) -> Caps {
    let (n, p) = (wide(&name), wide(&port));
    let (codes, sizes) = (dc_list::<u16>(&n, &p, DC_PAPERS as _), dc_list::<[i32; 2]>(&n, &p, DC_PAPERSIZE as _));
    let all: Vec<Paper> = codes.iter().zip(&sizes).map(|(&c, s)| paper(s[0] * 10, s[1] * 10, c as i16)).collect();
    let dm = Printer::open(&n).and_then(|h| h.devmode(&n));
    let dmp = dm.as_ref().map_or(null(), |d| d.as_ptr() as *const DEVMODEW);
    let code = if dmp.is_null() { 9 } else { (*dmp).Anonymous1.Anonymous1.dmPaperSize };
    let (papers, default_paper) = pick_papers(all, code);

    let (mut lp, mut m) = (300, [0i32; 4]);
    let ic = CreateICW(wide("WINSPOOL").as_ptr(), n.as_ptr(), null(), dmp);
    if !ic.is_null() {
        let g = |i: u32| GetDeviceCaps(ic, i as i32);
        lp = g(LOGPIXELSX as _).max(1);
        let hm = |v: i32, l: i32| ((v.max(0) as i64 * 2540) / l.max(1) as i64) as i32;
        let (lx, ly) = (lp, g(LOGPIXELSY as _));
        let (ox, oy) = (g(PHYSICALOFFSETX as _), g(PHYSICALOFFSETY as _));
        m = [
            hm(ox, lx),
            hm(oy, ly),
            hm(g(PHYSICALWIDTH as _) - g(HORZRES as _) - ox, lx),
            hm(g(PHYSICALHEIGHT as _) - g(VERTRES as _) - oy, ly),
        ];
        // Driver khai lề vô lý thì bỏ qua để không làm hỏng khung in phía máy khách.
        if m.iter().any(|v| *v > 3000) {
            m = [500; 4];
        }
        // Lề 0 cả bốn cạnh bị máy khách hiểu là chế độ in tràn viền, nên khai tối thiểu 1 mm.
        if m == [0; 4] {
            m = [100; 4];
        }
        DeleteDC(ic);
    }
    let (dl, pl) = (driver.to_lowercase(), port.to_lowercase());
    let is_virtual = ["pdf", "xps", "fax", "onenote", "image writer", "remote desktop", "anydesk", "ipp class driver"].iter().any(|k| dl.contains(k))
        || ["portprompt:", "nul:", "xpsport:", "shrfax:", "file:"].iter().any(|k| pl.starts_with(k));
    Caps {
        is_default: name == default,
        color: dc_cap(&n, &p, DC_COLORDEVICE as _) == 1,
        duplex: dc_cap(&n, &p, DC_DUPLEX as _) == 1,
        dpi: if lp >= 600 { 600 } else { 300 },
        margins: m,
        name,
        driver,
        location,
        papers,
        default_paper,
        is_virtual,
    }
}

pub fn status(name: &str) -> Status {
    let mut s = Status { text: "Sẵn sàng", ..Default::default() };
    let n = wide(name);
    let Some(h) = Printer::open(&n) else {
        return Status { stopped: true, reasons: vec!["connecting-to-device"], text: "Không mở được máy in" };
    };
    let (st, attr) = unsafe {
        let mut need = 0;
        GetPrinterW(h.0, 2, null_mut(), 0, &mut need);
        let mut b = buf(need);
        if GetPrinterW(h.0, 2, b.as_mut_ptr() as _, (b.len() * 8) as u32, &mut need) == 0 {
            return s;
        }
        let i = &*(b.as_ptr() as *const PRINTER_INFO_2W);
        (i.Status, i.Attributes)
    };
    // Giá trị PRINTER_STATUS_* trong winspool.h
    for (bit, reason, text, stop) in [
        (0x0000_0001u32, "paused", "Đang tạm dừng", true),
        (0x0000_0080, "offline-report", "Mất kết nối", true),
        (0x0000_1000, "offline-report", "Máy in không sẵn sàng", true),
        (0x0000_0008, "media-jam-error", "Kẹt giấy", true),
        (0x0000_0010, "media-empty-error", "Hết giấy", true),
        (0x0000_0040, "media-needed-error", "Lỗi giấy", true),
        (0x0040_0000, "cover-open-error", "Nắp máy in đang mở", true),
        (0x0002_0000, "marker-supply-low-warning", "Sắp hết mực", false),
        (0x0004_0000, "marker-supply-empty-error", "Hết mực", true),
        (0x0000_0002, "other-error", "Máy in báo lỗi", true),
    ] {
        if st & bit != 0 {
            if s.reasons.is_empty() || (stop && !s.stopped) {
                s.text = text;
            }
            s.reasons.push(reason);
            s.stopped |= stop;
        }
    }
    if attr & 0x400 != 0 && s.reasons.is_empty() {
        s = Status { stopped: true, reasons: vec!["offline-report"], text: "Offline" };
    }
    s
}

struct Dc(HDC);

impl Drop for Dc {
    fn drop(&mut self) {
        unsafe { DeleteDC(self.0) };
    }
}

#[repr(C)]
struct Bmi {
    h: BITMAPINFOHEADER,
    pal: [u32; 256],
}

pub fn print(c: &Caps, o: &Opts, open: &mut dyn FnMut() -> Result<Box<dyn Pages>, String>, cancel: &AtomicBool) -> PrintResult {
    let err = |what: &str| format!("{what} (mã lỗi Windows {})", unsafe { GetLastError() });
    let io = |e: std::io::Error| format!("Dữ liệu in lỗi: {e}");
    let mut doc = open()?;
    let Some(first) = doc.next_page().map_err(io)? else { return Err("Tài liệu không có trang nào".into()) };
    let n = wide(&c.name);
    let mut dm = Printer::open(&n).ok_or_else(|| err("Không mở được máy in"))?.devmode(&n).ok_or_else(|| err("Không đọc được cấu hình máy in"))?;

    let page_size = |p: &Page| {
        (p.dpi.0 > 0.0).then(|| ((p.w as f64 / p.dpi.0 * 2540.0).round() as i32, (p.h as f64 / p.dpi.1 * 2540.0).round() as i32))
    };
    // Kích thước trang thật đáng tin hơn thuộc tính khai kèm.
    let size = page_size(&first).or(o.size);
    let matched = size.and_then(|(w, h)| c.match_paper(w, h)).or(o.size.and_then(|(w, h)| c.match_paper(w, h)));
    unsafe {
        let d = &mut *(dm.as_mut_ptr() as *mut DEVMODEW);
        let f = &mut d.Anonymous1.Anonymous1;
        let landscape = size.is_some_and(|(w, h)| match matched {
            Some(p) => (w > h) != (p.w > p.h),
            None => false,
        });
        f.dmOrientation = if landscape { 2 } else { 1 };
        f.dmCopies = 1;
        f.dmScale = 100;
        let mut fields = 0x0000_0001 | 0x0000_0100;
        if let Some(p) = matched {
            f.dmPaperSize = p.code;
            fields |= 0x0000_0002;
            // Bỏ kích thước tự nhập và tên form còn sót trong cấu hình mặc định.
            d.dmFields &= !(0x0000_0004 | 0x0000_0008 | 0x0001_0000);
        }
        if let Some(col) = o.color {
            if c.color {
                d.dmColor = if col { 2 } else { 1 };
                fields |= 0x0000_0800;
            }
        }
        if let (Some(s), true) = (o.sides, c.duplex) {
            // Chiều lật tính theo tờ giấy dọc nên khớp trực tiếp với DMDUP_VERTICAL/HORIZONTAL.
            d.dmDuplex = match s {
                Sides::One => 1,
                Sides::LongEdge => 2,
                Sides::ShortEdge => 3,
            };
            fields |= 0x0000_1000;
        }
        d.dmFields |= fields;
        // Để driver tự hoà giải các thiết lập.
        if let Some(h) = Printer::open(&n) {
            let p = dm.as_mut_ptr() as *mut DEVMODEW;
            DocumentPropertiesW(null_mut(), h.0, n.as_ptr(), p, p, (DM_IN_BUFFER | DM_OUT_BUFFER) as _);
        }
        let dc = Dc(CreateDCW(wide("WINSPOOL").as_ptr(), n.as_ptr(), null(), dm.as_ptr() as _));
        if dc.0.is_null() {
            return Err(err("Không tạo được phiên in"));
        }
        let title = wide(&format!("{} - {}", if o.title.is_empty() { "Tài liệu" } else { &o.title }, o.user));
        // Dùng cho kiểm thử tự động với máy in "Microsoft Print to PDF".
        let out = std::env::var("NPS_OUTPUT_FILE").ok().map(|s| wide(&s));
        let di = DOCINFOW {
            cbSize: std::mem::size_of::<DOCINFOW>() as i32,
            lpszDocName: title.as_ptr(),
            lpszOutput: out.as_ref().map_or(null(), |v| v.as_ptr()),
            ..std::mem::zeroed()
        };
        if StartDocW(dc.0, &di) <= 0 {
            return Err(err("Windows không nhận lệnh in"));
        }
        let copies = if o.copies > 0 { o.copies as u32 } else { first.copies.clamp(1, 999) };
        let mut total = 0;
        let mut next = Some(first);
        let run = (|| {
            for k in 0..copies {
                if k > 0 {
                    doc = open()?;
                    next = doc.next_page().map_err(io)?;
                }
                let mut count = 0;
                while let Some(p) = next {
                    if StartPage(dc.0) <= 0 {
                        return Err(err("Không bắt đầu được trang in"));
                    }
                    draw(dc.0, &mut *doc, &p, cancel)?;
                    if EndPage(dc.0) <= 0 {
                        return Err(err("Không in xong trang"));
                    }
                    total += 1;
                    count += 1;
                    next = doc.next_page().map_err(io)?;
                }
                // In hai mặt nhiều bản: thêm trang trắng để bản sau bắt đầu ở mặt trước.
                if k + 1 < copies && count % 2 == 1 && c.duplex && matches!(o.sides, Some(Sides::LongEdge | Sides::ShortEdge)) {
                    StartPage(dc.0);
                    EndPage(dc.0);
                }
            }
            Ok(())
        })();
        match run {
            Ok(()) if EndDoc(dc.0) > 0 => Ok(total),
            Ok(()) => Err(err("Windows không nhận xong lệnh in")),
            Err(e) => {
                AbortDoc(dc.0);
                Err(e)
            }
        }
    }
}

unsafe fn draw(dc: HDC, doc: &mut dyn Pages, p: &Page, cancel: &AtomicBool) -> Result<(), String> {
    let g = |i: u32| GetDeviceCaps(dc, i as i32) as f64;
    let (lx, ly) = (g(LOGPIXELSX as _), g(LOGPIXELSY as _));
    let (pw, ph) = (g(PHYSICALWIDTH as _), g(PHYSICALHEIGHT as _));
    let (ox, oy) = (g(PHYSICALOFFSETX as _), g(PHYSICALOFFSETY as _));
    let (mut sx, mut sy, x0, y0);
    if p.dpi.0 > 0.0 {
        (sx, sy) = (lx / p.dpi.0, ly / p.dpi.1);
        // Trang lớn hơn giấy thật thì thu nhỏ đều cho vừa.
        let over = (p.w as f64 * sx / pw).max(p.h as f64 * sy / ph);
        if over > 1.02 {
            sx /= over;
            sy /= over;
        }
        (x0, y0) = (-ox, -oy);
    } else {
        // Ảnh: phóng vừa vùng in được, giữ tỉ lệ, canh giữa.
        let (aw, ah) = (g(HORZRES as _), g(VERTRES as _));
        let k = (aw / lx / p.w as f64).min(ah / ly / p.h as f64);
        (sx, sy) = (k * lx, k * ly);
        (x0, y0) = ((aw - p.w as f64 * sx) / 2.0, (ah - p.h as f64 * sy) / 2.0);
    }
    if (sx - 1.0).abs() < 0.002 && (sy - 1.0).abs() < 0.002 {
        (sx, sy) = (1.0, 1.0);
        SetStretchBltMode(dc, COLORONCOLOR as _);
    } else {
        SetStretchBltMode(dc, HALFTONE as _);
        SetBrushOrgEx(dc, 0, 0, null_mut());
    }
    let len = p.row_len();
    let stride = (len + 3) & !3;
    const BAND: u32 = 256;
    let mut bits = vec![0u8; stride * BAND as usize];
    let mut bmi: Bmi = std::mem::zeroed();
    bmi.h.biSize = std::mem::size_of::<BITMAPINFOHEADER>() as u32;
    bmi.h.biWidth = p.w as i32;
    bmi.h.biPlanes = 1;
    bmi.h.biBitCount = if p.color { 24 } else { 8 };
    if !p.color {
        bmi.h.biClrUsed = 256;
        for (i, c) in bmi.pal.iter_mut().enumerate() {
            *c = i as u32 * 0x01_0101;
        }
    }
    let mut y = 0;
    while y < p.h {
        if cancel.load(Ordering::Relaxed) {
            return Err("Đã huỷ".into());
        }
        let n = BAND.min(p.h - y);
        let mut blank = true;
        for r in 0..n as usize {
            let row = &mut bits[r * stride..r * stride + len];
            doc.row(row).map_err(|e| format!("Dữ liệu in lỗi: {e}"))?;
            blank = blank && row.iter().all(|&b| b == 255);
        }
        // Bỏ qua dải trắng: nhanh hơn và máy in cuộn không đẩy giấy thừa.
        if !blank {
            let (a, b) = ((y0 + y as f64 * sy).round() as i32, (y0 + (y + n) as f64 * sy).round() as i32);
            let (l, r) = (x0.round() as i32, (x0 + p.w as f64 * sx).round() as i32);
            bmi.h.biHeight = -(n as i32);
            let ok = StretchDIBits(
                dc, l, a, r - l, (b - a).max(1), 0, 0, p.w as i32, n as i32,
                bits.as_ptr() as _, &bmi as *const _ as _, DIB_RGB_COLORS, SRCCOPY,
            );
            if ok == 0 || ok == -1 {
                return Err(format!("Driver máy in từ chối dữ liệu (mã lỗi Windows {})", GetLastError()));
            }
        }
        y += n;
    }
    Ok(())
}
