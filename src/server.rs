//! Máy chủ IPP: danh sách máy in, hàng đợi và các thao tác IPP Everywhere / AirPrint.
use crate::backend::{self, Caps, Opts, Paper, Sides, Status};
use crate::config::Config;
use crate::http::{Body, Request, Response};
use crate::ipp::*;
use std::collections::HashMap;
use std::io::{self, BufReader, Write};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{channel, Sender};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant, SystemTime};

const OK: u16 = 0;
const BAD_REQUEST: u16 = 0x400;
const NOT_POSSIBLE: u16 = 0x404;
const NOT_FOUND: u16 = 0x406;
const TOO_LARGE: u16 = 0x408;
const BAD_FORMAT: u16 = 0x40A;
const ATTRS_UNSUPPORTED: u16 = 0x40B;
const BAD_CHARSET: u16 = 0x40D;
const BAD_COMPRESSION: u16 = 0x40F;
const INTERNAL: u16 = 0x500;
const BAD_OP: u16 = 0x501;
const BAD_VERSION: u16 = 0x503;
const MULTI_DOC: u16 = 0x509;

const OPS: &[i32] = &[2, 4, 5, 6, 8, 9, 10, 11, 0x39, 0x3B, 0x3C];
const FORMATS: &[&str] = &["application/octet-stream", "image/pwg-raster", "image/urf", "image/jpeg"];
const MAX_DOC: u64 = 4 << 30;

const PENDING: i32 = 3;
const HELD: i32 = 4;
const PROCESSING: i32 = 5;
const CANCELED: i32 = 7;
const ABORTED: i32 = 8;
const COMPLETED: i32 = 9;

pub struct Printer {
    pub id: String,
    pub caps: Caps,
    pub uuid: String,
}

pub struct Job {
    pub id: i32,
    pub printer: String,
    pub printer_name: String,
    pub state: i32,
    pub reason: &'static str,
    pub message: String,
    pub created: SystemTime,
    pub created_up: i32,
    started_up: i32,
    done_up: i32,
    pub pages: u32,
    size: u64,
    opts: Opts,
    sent: Attrs,
    format: String,
    file: Option<PathBuf>,
    receiving: bool,
    cancel: Arc<AtomicBool>,
    touched: Instant,
}

pub struct Server {
    pub cfg: Mutex<Config>,
    pub port: u16,
    pub host: String,
    pub printers: Mutex<Vec<Arc<Printer>>>,
    /// Mọi máy in trên PC (tên, có phải máy in ảo), kể cả máy không chia sẻ.
    pub all: Mutex<Vec<(String, bool)>>,
    /// Đã đọc xong danh sách máy in lần đầu.
    pub scanned: AtomicBool,
    status: Mutex<HashMap<String, Status>>,
    /// Máy in đang được hỏi trạng thái, để máy in treo không bị hỏi chồng.
    asking: Mutex<Vec<String>>,
    viewed: Mutex<Instant>,
    pub jobs: Mutex<Vec<Job>>,
    queues: Mutex<HashMap<String, Sender<i32>>>,
    next_id: Mutex<i32>,
    files: AtomicU64,
    start: Instant,
    config_up: Mutex<i32>,
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

/// Tên không dấu, an toàn để đặt trong địa chỉ.
pub fn slug(s: &str) -> String {
    const FOLD: &[(&str, char)] = &[
        ("àáảãạăằắẳẵặâầấẩẫậ", 'a'), ("èéẻẽẹêềếểễệ", 'e'), ("ìíỉĩị", 'i'),
        ("òóỏõọôồốổỗộơờớởỡợ", 'o'), ("ùúủũụưừứửữự", 'u'), ("ỳýỷỹỵ", 'y'), ("đ", 'd'),
    ];
    let mut o = String::new();
    for c in s.to_lowercase().chars() {
        let c = FOLD.iter().find(|f| f.0.contains(c)).map_or(c, |f| f.1);
        if c.is_ascii_alphanumeric() {
            o.push(c);
        } else if !o.is_empty() && !o.ends_with('-') {
            o.push('-');
        }
    }
    o.truncate(60);
    let o = o.trim_end_matches('-');
    if o.is_empty() { "may-in".into() } else { o.into() }
}

fn fnv(s: &str, seed: u64) -> u64 {
    s.bytes().fold(0xcbf2_9ce4_8422_2325 ^ seed, |h, b| (h ^ b as u64).wrapping_mul(0x0100_0000_01b3))
}

/// UUID cố định theo máy và tên máy in, để máy khách nhận lại đúng máy in sau khi khởi động lại.
fn uuid(host: &str, name: &str) -> String {
    // Giữ tiền tố của bản đầu để máy khách đã cài vẫn nhận ra máy in.
    let k = format!("9PrintShare/{host}/{name}");
    let (a, b) = (fnv(&k, 0), fnv(&k, 0x9E37_79B9_7F4A_7C15));
    format!("{:08x}-{:04x}-5{:03x}-{:04x}-{:012x}", a >> 32, (a >> 16) & 0xFFFF, a & 0xFFF, (b >> 48) & 0x3FFF | 0x8000, b & 0xFFFF_FFFF_FFFF)
}

/// Ngày giờ UTC theo định dạng DateAndTime của SNMP mà IPP dùng.
fn date(t: SystemTime) -> Val {
    let s = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs() as i64;
    let (days, sec) = (s.div_euclid(86400), s.rem_euclid(86400));
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + (m <= 2) as i64;
    Val::Date([(y >> 8) as u8, y as u8, m as u8, d as u8, (sec / 3600) as u8, (sec / 60 % 60) as u8, (sec % 60) as u8, 0, b'+', 0, 0])
}

pub fn temp_dir() -> PathBuf {
    std::env::temp_dir().join("9AirPrint")
}

type Outcome = Result<Vec<(u8, Attrs)>, (u16, String)>;

fn fail<T>(code: u16, m: &str) -> Result<T, (u16, String)> {
    Err((code, m.to_string()))
}

impl Server {
    pub fn new(cfg: Config, port: u16, host: String) -> Arc<Server> {
        // Dọn file in dở của lần chạy trước.
        let _ = std::fs::remove_dir_all(temp_dir());
        let _ = std::fs::create_dir_all(temp_dir());
        Arc::new(Server {
            cfg: Mutex::new(cfg),
            port,
            host,
            printers: Mutex::default(),
            all: Mutex::default(),
            scanned: AtomicBool::new(false),
            status: Mutex::default(),
            asking: Mutex::default(),
            viewed: Mutex::new(Instant::now()),
            jobs: Mutex::default(),
            queues: Mutex::default(),
            next_id: Mutex::new(1),
            files: AtomicU64::new(0),
            start: Instant::now(),
            config_up: Mutex::new(1),
        })
    }

    fn up(&self) -> i32 {
        self.start.elapsed().as_secs() as i32 + 1
    }

    /// Đọc lại danh sách máy in. Trả về true nếu có thay đổi.
    pub fn rescan(&self) -> bool {
        let cfg = lock(&self.cfg).clone();
        let found = backend::list();
        *lock(&self.all) = found.iter().map(|c| (c.name.clone(), c.is_virtual)).collect();
        let mut all: Vec<Caps> = found.into_iter().filter(|c| cfg.is_shared(&c.name, c.is_virtual)).collect();
        // Thứ tự cố định thì mã máy in trùng tên cũng cố định.
        all.sort_by(|a, b| a.name.cmp(&b.name));
        let mut list: Vec<Arc<Printer>> = vec![];
        for caps in all {
            let base = slug(&caps.name);
            let id = (1..).map(|n| if n == 1 { base.clone() } else { format!("{base}-{n}") }).find(|i| !list.iter().any(|p| p.id == *i));
            let uuid = uuid(&self.host, &caps.name);
            list.push(Arc::new(Printer { id: id.unwrap_or_default(), caps, uuid }));
        }
        let mut cur = lock(&self.printers);
        let same = cur.len() == list.len() && cur.iter().zip(&list).all(|(a, b)| a.id == b.id && a.caps == b.caps);
        if !same {
            *cur = list;
            *lock(&self.config_up) = self.up();
        }
        self.scanned.store(true, Ordering::Relaxed);
        !same
    }

    /// Máy in theo đường dẫn; `/ipp/print` hoặc `/` là máy in mặc định.
    fn find(&self, path: &str) -> Option<Arc<Printer>> {
        let l = lock(&self.printers);
        let path = path.split('?').next().unwrap_or("").trim_end_matches('/');
        match path.strip_prefix("/ipp/print/") {
            Some(id) => l.iter().find(|p| p.id == id).cloned(),
            None if matches!(path, "" | "/ipp" | "/ipp/print") => l.iter().find(|p| p.caps.is_default).or(l.first()).cloned(),
            None => None,
        }
    }

    pub fn find_id(&self, id: &str) -> Option<Arc<Printer>> {
        lock(&self.printers).iter().find(|p| p.id == id).cloned()
    }

    /// Trạng thái đọc gần nhất; None nếu chưa hỏi được lần nào.
    pub fn status(&self, name: &str) -> Option<Status> {
        lock(&self.status).get(name).cloned()
    }

    pub fn mark_viewed(&self) {
        *lock(&self.viewed) = Instant::now();
    }

    /// Có người đang xem trang thì cập nhật trạng thái dày hơn.
    pub fn is_viewed(&self) -> bool {
        lock(&self.viewed).elapsed() < Duration::from_secs(20)
    }

    /// Hỏi trạng thái mọi máy in cùng lúc ở luồng nền; máy in treo không làm chậm máy khác.
    pub fn refresh_status(self: &Arc<Self>) {
        let names: Vec<String> = lock(&self.printers).iter().map(|p| p.caps.name.clone()).collect();
        for n in names {
            {
                let mut a = lock(&self.asking);
                if a.contains(&n) {
                    continue;
                }
                a.push(n.clone());
            }
            let s = self.clone();
            std::thread::spawn(move || {
                let st = backend::status(&n);
                lock(&s.asking).retain(|x| *x != n);
                lock(&s.status).insert(n, st);
            });
        }
    }

    // ---------- IPP ----------

    pub fn ipp(self: &Arc<Self>, q: &Request, body: &mut Body) -> Response {
        let mut body = BufReader::with_capacity(256 * 1024, body);
        let m = match Message::read(&mut body) {
            Ok(m) => m,
            Err(e) => return Response::text("400 Bad Request", &e.to_string()),
        };
        let res = self.dispatch(q, &m, &mut body);
        let (code, text, groups) = match res {
            Ok(g) => (OK, String::new(), g),
            Err((c, t)) => {
                crate::log(&format!("IPP thao tác 0x{:02X} {}: từ chối 0x{c:04X} {t}", m.code, q.path));
                (c, t, vec![])
            }
        };
        let mut b = B::default();
        b.s(T_CHARSET, "attributes-charset", &["utf-8"]).s(T_LANG, "attributes-natural-language", &["en"]);
        if !text.is_empty() {
            b.s(T_TEXT, "status-message", &[&text]);
        }
        let mut all = vec![(G_OPERATION, b.0)];
        all.extend(groups);
        let version = if (1..=2).contains(&m.version.0) { m.version } else { (2, 0) };
        Response::new("200 OK", "application/ipp", Message { version, code, id: m.id, groups: all }.write())
    }

    fn dispatch(self: &Arc<Self>, q: &Request, m: &Message, body: &mut dyn io::Read) -> Outcome {
        if !matches!(m.version, (1, 0 | 1) | (2, 0..=2)) {
            return fail(BAD_VERSION, "Phiên bản IPP không hỗ trợ");
        }
        let op = m.group(G_OPERATION);
        if m.id <= 0 || m.groups.first().map(|g| g.0) != Some(G_OPERATION) || op.len() < 2 {
            return fail(BAD_REQUEST, "Thiếu thông tin bắt buộc");
        }
        if op[0].name != "attributes-charset" || op[1].name != "attributes-natural-language" {
            return fail(BAD_REQUEST, "Thứ tự thuộc tính sai");
        }
        if !matches!(op[0].vals[0].str().map(|s| s.to_ascii_lowercase()).as_deref(), Some("utf-8" | "us-ascii")) {
            return fail(BAD_CHARSET, "Chỉ hỗ trợ utf-8");
        }
        if !OPS.contains(&(m.code as i32)) {
            return fail(BAD_OP, "Thao tác không hỗ trợ");
        }
        // Máy in: ưu tiên printer-uri, vì vài máy khách gửi tới đường dẫn khác.
        let uri = get(op, "printer-uri").or(get(op, "job-uri")).and_then(|v| v.str());
        if uri.is_none() {
            return fail(BAD_REQUEST, "Thiếu printer-uri");
        }
        let up = uri.and_then(|u| u.split_once("://")).map(|(_, r)| r.find('/').map_or("/", |i| &r[i..]));
        let job_path = up.and_then(|p| p.strip_prefix("/ipp/job/")).and_then(|s| s.parse::<i32>().ok());
        let printer = match job_path {
            Some(_) => None,
            None => match up.and_then(|p| self.find(p)) {
                Some(p) => Some(p),
                None => return fail(NOT_FOUND, "Không có máy in này"),
            },
        };
        let base = self.base(q);
        let job_id = job_path.or(get(op, "job-id").and_then(|v| v.int()));

        match (m.code, printer) {
            (0x0B, Some(p)) => {
                let a = self.printer_attrs(&p, &base);
                Ok(vec![(G_PRINTER, filter(a, op, None))])
            }
            (0x04, Some(p)) => {
                self.check(op, m.group(G_JOB), &p)?;
                Ok(vec![])
            }
            (0x02, Some(p)) => {
                let j = self.create(m, &p)?;
                self.receive(j, body, op)?;
                Ok(vec![(G_JOB, self.job_brief(j, &base))])
            }
            (0x05, Some(p)) => {
                let j = self.create(m, &p)?;
                Ok(vec![(G_JOB, self.job_brief(j, &base))])
            }
            (0x0A, Some(p)) => self.get_jobs(op, &p, &base),
            (0x39, Some(p)) => {
                let user = get(op, "requesting-user-name").and_then(|v| v.str()).unwrap_or("").to_string();
                let ids: Vec<i32> = lock(&self.jobs)
                    .iter()
                    .filter(|j| j.printer == p.id && j.opts.user == user && j.state < CANCELED)
                    .map(|j| j.id)
                    .collect();
                ids.iter().for_each(|i| drop(self.cancel(*i)));
                Ok(vec![])
            }
            (0x3C, Some(p)) => {
                crate::notify("Có máy khách đang tìm máy in", &p.caps.name);
                Ok(vec![])
            }
            (0x06 | 0x08 | 0x09 | 0x3B, _) => {
                let Some(id) = job_id else { return fail(BAD_REQUEST, "Thiếu job-id") };
                if !lock(&self.jobs).iter().any(|j| j.id == id) {
                    return fail(NOT_FOUND, "Không có lệnh in này");
                }
                match m.code {
                    0x06 => {
                        let Some(Val::Bool(last)) = get(op, "last-document") else {
                            return fail(BAD_REQUEST, "Thiếu last-document");
                        };
                        let p = self.job_printer(id)?;
                        self.check(op, &[], &p)?;
                        self.send_document(id, body, op, *last)?;
                        Ok(vec![(G_JOB, self.job_brief(id, &base))])
                    }
                    0x08 => {
                        self.cancel(id)?;
                        Ok(vec![])
                    }
                    0x09 => {
                        let l = lock(&self.jobs);
                        let Some(j) = l.iter().find(|j| j.id == id) else { return fail(NOT_FOUND, "") };
                        Ok(vec![(G_JOB, filter(self.job_attrs(j, &base), op, None))])
                    }
                    _ => {
                        let waiting = lock(&self.jobs).iter().any(|j| j.id == id && j.state == HELD);
                        if waiting {
                            self.finish(id, ABORTED, "aborted-by-system", "Không nhận được tài liệu", 0);
                        }
                        Ok(vec![])
                    }
                }
            }
            _ => fail(BAD_REQUEST, "Thiếu printer-uri"),
        }
    }

    fn base(&self, q: &Request) -> String {
        let h = if q.host.is_empty() { self.host.clone() } else { q.host.clone() };
        if h.contains(':') { h } else { format!("{h}:{}", self.port) }
    }

    /// Kiểm tra định dạng và các thuộc tính không đáp ứng được.
    fn check(&self, op: &[Attr], job: &[Attr], p: &Printer) -> Result<(), (u16, String)> {
        if let Some(c) = get(op, "compression").and_then(|v| v.str()) {
            if c != "none" {
                return fail(BAD_COMPRESSION, "Không hỗ trợ nén");
            }
        }
        if let Some(f) = get(op, "document-format").and_then(|v| v.str()) {
            if !FORMATS.contains(&f) {
                return fail(BAD_FORMAT, &format!("Không hỗ trợ {f}"));
            }
        }
        // Chỉ từ chối khi máy khách yêu cầu làm đúng tuyệt đối.
        if matches!(get(op, "ipp-attribute-fidelity"), Some(Val::Bool(true))) {
            let o = options(op, job);
            let paper = o.size.is_none_or(|(w, h)| p.caps.match_paper(w, h).is_some());
            let sides = p.caps.duplex || !matches!(o.sides, Some(Sides::LongEdge | Sides::ShortEdge));
            let media = get(job, "media").and_then(|v| v.str()).is_none_or(|m| media_size(m).is_some());
            if !paper || !sides || !media {
                return fail(ATTRS_UNSUPPORTED, "Máy in không có khổ giấy hoặc kiểu in này");
            }
        }
        Ok(())
    }

    fn create(&self, m: &Message, p: &Printer) -> Result<i32, (u16, String)> {
        let (op, job) = (m.group(G_OPERATION), m.group(G_JOB));
        self.check(op, job, p)?;
        let mut n = lock(&self.next_id);
        let id = *n;
        *n += 1;
        let mut l = lock(&self.jobs);
        let done = l.iter().filter(|j| j.state >= CANCELED).count();
        if done > 200 {
            if let Some(i) = l.iter().position(|j| j.state >= CANCELED) {
                l.remove(i);
            }
        }
        if l.len() > 1000 {
            return fail(0x507, "Quá nhiều lệnh in đang chờ");
        }
        l.push(Job {
            id,
            printer: p.id.clone(),
            printer_name: p.caps.name.clone(),
            state: HELD,
            reason: "job-incoming",
            message: String::new(),
            created: SystemTime::now(),
            created_up: self.up(),
            started_up: 0,
            done_up: 0,
            pages: 0,
            size: 0,
            opts: options(op, job),
            sent: job.iter().filter(|a| JOB_ATTRS.contains(&a.name.as_str())).cloned().collect(),
            format: get(op, "document-format").and_then(|v| v.str()).unwrap_or(FORMATS[0]).into(),
            file: None,
            receiving: false,
            cancel: Arc::default(),
            touched: Instant::now(),
        });
        Ok(id)
    }

    fn job_printer(&self, id: i32) -> Result<Arc<Printer>, (u16, String)> {
        let pid = lock(&self.jobs).iter().find(|j| j.id == id).map(|j| j.printer.clone());
        pid.and_then(|p| self.find_id(&p)).ok_or((NOT_FOUND, "Máy in không còn".into()))
    }

    fn send_document(self: &Arc<Self>, id: i32, body: &mut dyn io::Read, op: &[Attr], last: bool) -> Result<(), (u16, String)> {
        {
            let l = lock(&self.jobs);
            let Some(j) = l.iter().find(|j| j.id == id) else { return fail(NOT_FOUND, "") };
            if j.receiving || j.file.is_some() || (j.state != HELD && j.state < CANCELED) {
                // Tài liệu rỗng cuối cùng để đóng lệnh in là hợp lệ.
                let mut one = [0u8];
                if last && matches!(body.read(&mut one), Ok(0)) {
                    return Ok(());
                }
                return fail(MULTI_DOC, "Mỗi lệnh in chỉ nhận một tài liệu");
            }
            if j.state != HELD {
                return fail(NOT_POSSIBLE, "Lệnh in đã kết thúc");
            }
        }
        self.receive(id, body, op)
    }

    /// Nhận tài liệu vào file tạm rồi đưa vào hàng đợi của máy in.
    fn receive(self: &Arc<Self>, id: i32, body: &mut dyn io::Read, op: &[Attr]) -> Result<(), (u16, String)> {
        let (cancel, pid) = {
            let mut l = lock(&self.jobs);
            let Some(j) = l.iter_mut().find(|j| j.id == id) else { return fail(NOT_FOUND, "") };
            j.receiving = true;
            if let Some(f) = get(op, "document-format").and_then(|v| v.str()) {
                j.format = f.into();
            }
            if j.opts.title.is_empty() {
                j.opts.title = get(op, "document-name").and_then(|v| v.str()).unwrap_or("").into();
            }
            (j.cancel.clone(), j.printer.clone())
        };
        let path = temp_dir().join(format!("{}-{}.prn", std::process::id(), self.files.fetch_add(1, Ordering::Relaxed)));
        let res = (|| -> io::Result<u64> {
            let mut f = std::fs::File::create(&path)?;
            let mut buf = vec![0u8; 256 * 1024];
            let mut n = 0u64;
            loop {
                let k = body.read(&mut buf)?;
                if k == 0 {
                    f.flush()?;
                    return Ok(n);
                }
                n += k as u64;
                if n > MAX_DOC {
                    return Err(io::ErrorKind::FileTooLarge.into());
                }
                if cancel.load(Ordering::Relaxed) {
                    return Err(io::ErrorKind::Interrupted.into());
                }
                f.write_all(&buf[..k])?;
            }
        })();
        let bad = match &res {
            Ok(0) => Some((BAD_REQUEST, "Tài liệu rỗng".to_string())),
            Ok(_) => None,
            Err(e) if e.kind() == io::ErrorKind::FileTooLarge => Some((TOO_LARGE, "Tài liệu quá lớn".into())),
            Err(e) => Some((INTERNAL, format!("Nhận tài liệu lỗi: {e}"))),
        };
        if let Some((c, t)) = bad {
            let _ = std::fs::remove_file(&path);
            self.finish(id, ABORTED, "aborted-by-system", &t, 0);
            return Err((c, t));
        }
        {
            let mut l = lock(&self.jobs);
            let Some(j) = l.iter_mut().find(|j| j.id == id) else { return fail(NOT_FOUND, "") };
            if j.state != HELD {
                let _ = std::fs::remove_file(&path);
                return Ok(());
            }
            j.size = res.unwrap_or(0);
            j.file = Some(path);
            j.receiving = false;
            j.state = PENDING;
            j.reason = "none";
        }
        self.enqueue(&pid, id);
        Ok(())
    }

    fn enqueue(self: &Arc<Self>, pid: &str, id: i32) {
        let mut q = lock(&self.queues);
        let tx = q.entry(pid.to_string()).or_insert_with(|| {
            // Mỗi máy in một luồng: in tuần tự, máy này kẹt không ảnh hưởng máy kia.
            let (tx, rx) = channel();
            let s = self.clone();
            std::thread::spawn(move || rx.iter().for_each(|id| s.run(id)));
            tx
        });
        let _ = tx.send(id);
    }

    fn run(&self, id: i32) {
        let (path, opts, cancel, pid) = {
            let mut l = lock(&self.jobs);
            let Some(j) = l.iter_mut().find(|j| j.id == id && j.state == PENDING) else { return };
            j.state = PROCESSING;
            j.reason = "job-printing";
            j.started_up = self.up();
            (j.file.clone(), j.opts.clone(), j.cancel.clone(), j.printer.clone())
        };
        let r = match (self.find_id(&pid), path) {
            (Some(p), Some(path)) => {
                let mut open = || {
                    std::fs::File::open(&path)
                        .and_then(|f| crate::raster::open(BufReader::with_capacity(1 << 20, f)))
                        .map_err(|e| e.to_string())
                };
                backend::print(&p.caps, &opts, &mut open, &cancel)
            }
            _ => Err("Máy in không còn trên máy chủ".into()),
        };
        match r {
            Ok(n) => self.finish(id, COMPLETED, "job-completed-successfully", "", n),
            Err(_) if cancel.load(Ordering::Relaxed) => self.finish(id, CANCELED, "job-canceled-by-user", "", 0),
            Err(e) => {
                crate::notify("In không thành công", &e);
                self.finish(id, ABORTED, "aborted-by-system", &e, 0)
            }
        }
    }

    fn finish(&self, id: i32, state: i32, reason: &'static str, msg: &str, pages: u32) {
        let mut l = lock(&self.jobs);
        let Some(j) = l.iter_mut().find(|j| j.id == id && j.state < CANCELED) else { return };
        j.state = state;
        j.reason = reason;
        j.message = msg.into();
        j.pages = pages;
        j.done_up = self.up();
        j.receiving = false;
        if let Some(f) = j.file.take() {
            let _ = std::fs::remove_file(f);
        }
        crate::log(&format!("Lệnh {id} [{}] {} KB, {}, {pages} trang: {} {msg}", j.printer_name, j.size / 1024, j.format, state_text(state)));
    }

    fn cancel(&self, id: i32) -> Result<(), (u16, String)> {
        let st = lock(&self.jobs).iter().find(|j| j.id == id).map(|j| (j.state, j.cancel.clone()));
        match st {
            Some((s, c)) if s < CANCELED => {
                c.store(true, Ordering::Relaxed);
                // Đang in thì để luồng in tự dừng và kết thúc phiên GDI.
                if s != PROCESSING {
                    self.finish(id, CANCELED, "job-canceled-by-user", "", 0);
                }
                Ok(())
            }
            _ => fail(NOT_POSSIBLE, "Lệnh in đã kết thúc"),
        }
    }

    /// Bỏ các lệnh in tạo xong mà máy khách không gửi tài liệu.
    pub fn sweep(&self) {
        let old: Vec<i32> = lock(&self.jobs)
            .iter()
            .filter(|j| j.state == HELD && !j.receiving && j.touched.elapsed() > Duration::from_secs(120))
            .map(|j| j.id)
            .collect();
        old.iter().for_each(|i| self.finish(*i, ABORTED, "aborted-by-system", "Máy khách không gửi tài liệu", 0));
    }

    // ---------- Thuộc tính lệnh in ----------

    fn job_brief(&self, id: i32, base: &str) -> Attrs {
        let l = lock(&self.jobs);
        let Some(j) = l.iter().find(|j| j.id == id) else { return vec![] };
        let want = ["job-id", "job-uri", "job-state", "job-state-reasons", "job-state-message", "job-printer-uri"];
        self.job_attrs(j, base).into_iter().filter(|a| want.contains(&a.name.as_str())).collect()
    }

    fn job_attrs(&self, j: &Job, base: &str) -> Attrs {
        let mut b = B::default();
        let time = |v: i32| if v > 0 { Val::Int(T_INT, v) } else { Val::None(0x13) };
        let dt = |v: i32| if v > 0 { date(j.created + Duration::from_secs((v - j.created_up).max(0) as u64)) } else { Val::None(0x13) };
        b.s(T_URI, "job-uri", &[&format!("ipp://{base}/ipp/job/{}", j.id)])
            .int("job-id", &[j.id])
            .s(T_URI, "job-printer-uri", &[&format!("ipp://{base}/ipp/print/{}", j.printer)])
            .s(T_URI, "job-more-info", &[&format!("http://{base}/")])
            .s(T_URI, "job-uuid", &[&format!("urn:uuid:{}", uuid(&self.host, &format!("job{}{:?}", j.id, j.created)))])
            .s(T_NAME, "job-name", &[if j.opts.title.is_empty() { "Untitled" } else { &j.opts.title }])
            .s(T_NAME, "job-originating-user-name", &[if j.opts.user.is_empty() { "anonymous" } else { &j.opts.user }])
            .en("job-state", &[j.state])
            .kw("job-state-reasons", &[j.reason])
            .s(T_TEXT, "job-state-message", &[&j.message])
            .int("job-k-octets", &[(j.size.div_ceil(1024)) as i32])
            .int("job-impressions-completed", &[j.pages as i32])
            .int("job-media-sheets-completed", &[j.pages as i32])
            .int("job-printer-up-time", &[self.up()])
            .int("time-at-creation", &[j.created_up])
            .vals("time-at-processing", vec![time(j.started_up)])
            .vals("time-at-completed", vec![time(j.done_up)])
            .vals("date-time-at-creation", vec![date(j.created)])
            .vals("date-time-at-processing", vec![dt(j.started_up)])
            .vals("date-time-at-completed", vec![dt(j.done_up)])
            .int("number-of-documents", &[(j.size > 0) as i32])
            .s(T_MIME, "document-format-supplied", &[&j.format])
            .s(T_CHARSET, "attributes-charset", &["utf-8"])
            .s(T_LANG, "attributes-natural-language", &["en"])
            .s(T_KEYWORD, "compression-supplied", &["none"]);
        b.0.extend(j.sent.iter().cloned());
        b.0
    }

    fn get_jobs(&self, op: &[Attr], p: &Printer, base: &str) -> Outcome {
        let which = get(op, "which-jobs").and_then(|v| v.str()).unwrap_or("not-completed");
        let done = match which {
            "completed" => true,
            "not-completed" => false,
            _ => return fail(ATTRS_UNSUPPORTED, "which-jobs không hỗ trợ"),
        };
        let mine = matches!(get(op, "my-jobs"), Some(Val::Bool(true)));
        let user = get(op, "requesting-user-name").and_then(|v| v.str()).unwrap_or("");
        let limit = get(op, "limit").and_then(|v| v.int()).filter(|n| *n > 0).unwrap_or(i32::MAX) as usize;
        let l = lock(&self.jobs);
        let mut v: Vec<&Job> = l.iter().filter(|j| j.printer == p.id && (j.state >= CANCELED) == done && (!mine || j.opts.user == user)).collect();
        if done {
            v.reverse();
        }
        Ok(v.into_iter().take(limit).map(|j| (G_JOB, filter(self.job_attrs(j, base), op, Some(&["job-uri", "job-id"])))).collect())
    }

    // ---------- Thuộc tính máy in ----------

    fn printer_attrs(&self, p: &Printer, base: &str) -> Attrs {
        let c = &p.caps;
        let st = self.status(&c.name).unwrap_or_default();
        let (queued, busy) = {
            let l = lock(&self.jobs);
            let mine = || l.iter().filter(|j| j.printer == p.id);
            (mine().filter(|j| j.state < CANCELED).count() as i32, mine().any(|j| j.state == PROCESSING))
        };
        let def = &c.papers[c.default_paper];
        let names: Vec<&str> = c.papers.iter().map(|p| p.key.as_str()).collect();
        let margins = |i: usize| c.margins[i];
        let size = |p: &Paper| {
            let mut b = B::default();
            b.int("x-dimension", &[p.w]).int("y-dimension", &[p.h]);
            Val::Col(b.0)
        };
        let col = |p: &Paper| {
            let mut b = B::default();
            b.vals("media-size", vec![size(p)])
                .kw("media-size-name", &[&p.key])
                .int("media-left-margin", &[margins(0)])
                .int("media-top-margin", &[margins(1)])
                .int("media-right-margin", &[margins(2)])
                .int("media-bottom-margin", &[margins(3)])
                .kw("media-source", &["auto"])
                .kw("media-type", &["stationery"]);
            Val::Col(b.0)
        };
        let sides: &[&str] = if c.duplex { &["one-sided", "two-sided-long-edge", "two-sided-short-edge"] } else { &["one-sided"] };
        let modes: &[&str] = if c.color { &["auto", "color", "monochrome"] } else { &["auto", "monochrome"] };
        let types: &[&str] = if c.color { &["srgb_8", "sgray_8", "black_1"] } else { &["sgray_8", "srgb_8", "black_1"] };
        let res: Vec<Val> = if c.dpi >= 600 { vec![Val::Res(300, 300), Val::Res(600, 600)] } else { vec![Val::Res(300, 300)] };
        let def_res = vec![Val::Res(c.dpi, c.dpi)];
        let urf = urf(c);
        let urf: Vec<&str> = urf.split(',').collect();
        let uri = format!("ipp://{base}/ipp/print/{}", p.id);
        let model = make_model(c);
        let (mfg, mdl) = model.split_once(' ').unwrap_or(("Generic", &model));
        let state = if st.stopped { 5 } else if busy { 4 } else { 3 };
        let reasons = if st.reasons.is_empty() { vec!["none"] } else { st.reasons.clone() };
        let up = self.up();
        let conf = *lock(&self.config_up);
        let now = SystemTime::now();
        let ago = |s: i32| date(now - Duration::from_secs((up - s).max(0) as u64));

        let mut b = B::default();
        if c.color {
            b.int("pages-per-minute-color", &[20]);
        }
        b.s(T_CHARSET, "charset-configured", &["utf-8"])
            .s(T_CHARSET, "charset-supported", &["utf-8", "us-ascii"])
            .b("color-supported", c.color)
            .kw("compression-supported", &["none"])
            .int("copies-default", &[1])
            .vals("copies-supported", vec![Val::Range(1, 999)])
            .s(T_MIME, "document-format-default", &["application/octet-stream"])
            .s(T_MIME, "document-format-supported", FORMATS)
            .s(T_MIME, "document-format-preferred", &["image/pwg-raster"])
            .en("finishings-default", &[3])
            .en("finishings-supported", &[3])
            .s(T_LANG, "generated-natural-language-supported", &["en"])
            .kw("identify-actions-default", &["display"])
            .kw("identify-actions-supported", &["display"])
            .kw("ipp-features-supported", &["ipp-everywhere"])
            .kw("ipp-versions-supported", &["1.1", "2.0"])
            .kw("job-creation-attributes-supported", JOB_ATTRS)
            .b("job-ids-supported", true)
            .int("job-priority-default", &[50])
            .int("job-priority-supported", &[1])
            .kw("job-sheets-default", &["none"])
            .kw("job-sheets-supported", &["none"])
            .vals("job-k-octets-supported", vec![Val::Range(0, (MAX_DOC / 1024) as i32)])
            .en("landscape-orientation-requested-preferred", &[4])
            .int("media-bottom-margin-supported", &uniq(&[margins(3)]))
            .int("media-left-margin-supported", &uniq(&[margins(0)]))
            .int("media-right-margin-supported", &uniq(&[margins(2)]))
            .int("media-top-margin-supported", &uniq(&[margins(1)]))
            .vals("media-col-database", c.papers.iter().map(col).collect())
            .vals("media-col-default", vec![col(def)])
            .vals("media-col-ready", vec![col(def)])
            .kw("media-col-supported", &["media-size", "media-size-name", "media-top-margin", "media-left-margin", "media-right-margin", "media-bottom-margin", "media-source", "media-type"])
            .kw("media-default", &[&def.key])
            .kw("media-ready", &[&def.key])
            .kw("media-supported", &names)
            .vals("media-size-supported", c.papers.iter().map(size).collect())
            .kw("media-source-supported", &["auto"])
            .kw("media-type-supported", &["stationery"])
            .kw("multiple-document-handling-default", &["separate-documents-collated-copies"])
            .kw("multiple-document-handling-supported", &["separate-documents-collated-copies"])
            .b("multiple-document-jobs-supported", false)
            .int("multiple-operation-time-out", &[120])
            .kw("multiple-operation-time-out-action", &["abort-job"])
            .s(T_LANG, "natural-language-configured", &["en"])
            .int("number-up-default", &[1])
            .int("number-up-supported", &[1])
            .en("operations-supported", OPS)
            .en("orientation-requested-default", &[3])
            .en("orientation-requested-supported", &[3, 4, 5, 6])
            .kw("output-bin-default", &["face-down"])
            .kw("output-bin-supported", &["face-down"])
            .kw("overrides-supported", &["document-number", "pages"])
            .b("page-ranges-supported", false)
            .int("pages-per-minute", &[20])
            .kw("pdl-override-supported", &["attempted"])
            .b("preferred-attributes-supported", false)
            .kw("print-color-mode-default", &[if c.color { "color" } else { "monochrome" }])
            .kw("print-color-mode-supported", modes)
            .kw("print-content-optimize-default", &["auto"])
            .kw("print-content-optimize-supported", &["auto"])
            .en("print-quality-default", &[4])
            .en("print-quality-supported", &[4])
            .kw("print-rendering-intent-default", &["auto"])
            .kw("print-rendering-intent-supported", &["auto"])
            .kw("print-scaling-default", &["auto"])
            .kw("print-scaling-supported", &["auto", "auto-fit", "fill", "fit", "none"])
            .vals("printer-config-change-date-time", vec![ago(conf)])
            .int("printer-config-change-time", &[conf])
            .vals("printer-current-time", vec![date(now)])
            .s(T_TEXT, "printer-device-id", &[&format!("MFG:{mfg};MDL:{mdl};CMD:PWGRaster,AppleRaster,JPEG,URF;CLS:PRINTER;DES:{model};")])
            .s(T_TEXT, "printer-dns-sd-name", &[&crate::mdns::instance(&c.name, &self.host)])
            .vals("printer-geo-location", vec![Val::None(0x12)])
            .kw("printer-get-attributes-supported", &["document-format"])
            .s(T_URI, "printer-icons", &[&format!("http://{base}/icon128.png"), &format!("http://{base}/icon512.png")])
            .s(T_TEXT, "printer-info", &[&c.name])
            .vals("printer-input-tray", vec![Val::Raw(T_OCTET, b"type=other;mediafeed=0;mediaxfeed=0;maxcapacity=-2;level=-2;status=0;name=auto;".to_vec())])
            .b("printer-is-accepting-jobs", true)
            .kw("printer-kind", &["document"])
            .s(T_TEXT, "printer-location", &[if c.location.is_empty() { &self.host } else { &c.location }])
            .s(T_TEXT, "printer-make-and-model", &[&model])
            .s(T_URI, "printer-more-info", &[&format!("http://{base}/")])
            .s(T_NAME, "printer-name", &[&c.name])
            .s(T_TEXT, "printer-organization", &[""])
            .s(T_TEXT, "printer-organizational-unit", &[""])
            .vals("printer-output-tray", vec![Val::Raw(T_OCTET, b"type=unRemovableBin;maxcapacity=-2;remaining=-2;status=0;name=face-down;stackingorder=firstToLast;pagedelivery=faceDown;".to_vec())])
            .vals("printer-resolution-default", def_res.clone())
            .vals("printer-resolution-supported", res.clone())
            .en("printer-state", &[state])
            .vals("printer-state-change-date-time", vec![ago(conf)])
            .int("printer-state-change-time", &[conf])
            .s(T_TEXT, "printer-state-message", &[st.text])
            .kw("printer-state-reasons", &reasons)
            .vals("printer-supply", vec![Val::Raw(T_OCTET, b"index=1;class=supplyThatIsConsumed;type=toner;unit=percent;maxcapacity=100;level=-2;colorantname=black;".to_vec())])
            .s(T_TEXT, "printer-supply-description", &["Toner"])
            .s(T_URI, "printer-supply-info-uri", &[&format!("http://{base}/")])
            .int("printer-up-time", &[up])
            .s(T_URI, "printer-uri-supported", &[&uri])
            .s(T_URI, "printer-uuid", &[&format!("urn:uuid:{}", p.uuid)])
            .vals("pwg-raster-document-resolution-supported", res)
            .kw("pwg-raster-document-sheet-back", &["normal"])
            .kw("pwg-raster-document-type-supported", types)
            .int("queued-job-count", &[queued])
            .kw("sides-default", &["one-sided"])
            .kw("sides-supported", sides)
            .kw("urf-supported", &urf)
            .kw("uri-authentication-supported", &["none"])
            .kw("uri-security-supported", &["none"])
            .kw("which-jobs-supported", &["completed", "not-completed"]);
        b.0
    }
}

pub const JOB_ATTRS: &[&str] = &[
    "copies", "finishings", "ipp-attribute-fidelity", "job-name", "media", "media-col", "multiple-document-handling",
    "orientation-requested", "output-bin", "print-color-mode", "print-content-optimize", "print-quality",
    "print-rendering-intent", "print-scaling", "printer-resolution", "sides",
];

pub fn state_text(s: i32) -> &'static str {
    match s {
        PENDING => "Đang chờ",
        HELD => "Đang nhận",
        PROCESSING => "Đang in",
        CANCELED => "Đã huỷ",
        ABORTED => "Lỗi",
        _ => "Đã gửi máy in",
    }
}

fn uniq(v: &[i32]) -> Vec<i32> {
    let mut v = v.to_vec();
    v.dedup();
    v
}

/// Khả năng theo cách ghi của AirPrint.
pub fn urf(c: &Caps) -> String {
    format!(
        "V1.4,W8,{}CP255,PQ4,{}{}",
        if c.color { "SRGB24," } else { "" },
        if c.dpi >= 600 { "RS300-600" } else { "RS300" },
        if c.duplex { ",DM1" } else { "" }
    )
}

/// Tên hãng và model, chỉ gồm ký tự an toàn cho device-id.
pub fn make_model(c: &Caps) -> String {
    let s: String = c.driver.chars().filter(|ch| ch.is_ascii() && !matches!(ch, ';' | ':' | ',')).collect();
    let s = s.split_whitespace().collect::<Vec<_>>().join(" ");
    if s.contains(' ') { s } else { format!("Generic {}", if s.is_empty() { "Printer" } else { &s }) }
}

/// Kích thước lấy từ tên khổ giấy PWG, ví dụ iso_a4_210x297mm.
fn media_size(name: &str) -> Option<(i32, i32)> {
    let d = name.rsplit('_').next()?;
    let (d, k) = match (d.strip_suffix("mm"), d.strip_suffix("in")) {
        (Some(d), _) => (d, 100.0),
        (_, Some(d)) => (d, 2540.0),
        _ => return None,
    };
    let (w, h) = d.split_once('x')?;
    let f = |s: &str| s.parse::<f64>().ok().filter(|v| *v > 0.0 && *v < 10_000.0).map(|v| (v * k).round() as i32);
    Some((f(w)?, f(h)?))
}

fn options(op: &[Attr], job: &[Attr]) -> Opts {
    let kw = |n: &str| get(job, n).and_then(|v| v.str());
    let col = match get(job, "media-col") {
        Some(Val::Col(c)) => match get(c, "media-size") {
            Some(Val::Col(s)) => get(s, "x-dimension").and_then(|v| v.int()).zip(get(s, "y-dimension").and_then(|v| v.int())),
            _ => get(c, "media-size-name").and_then(|v| v.str()).and_then(media_size),
        },
        _ => None,
    };
    Opts {
        title: get(op, "job-name").and_then(|v| v.str()).unwrap_or("").into(),
        user: get(op, "requesting-user-name").and_then(|v| v.str()).unwrap_or("").into(),
        copies: get(job, "copies").and_then(|v| v.int()).map_or(0, |n| n.clamp(1, 999)),
        sides: match kw("sides") {
            Some("one-sided") => Some(Sides::One),
            Some("two-sided-long-edge") => Some(Sides::LongEdge),
            Some("two-sided-short-edge") => Some(Sides::ShortEdge),
            _ => None,
        },
        color: match kw("print-color-mode") {
            Some("color") => Some(true),
            Some("monochrome" | "bi-level" | "process-monochrome") => Some(false),
            _ => None,
        },
        size: col.or(kw("media").and_then(media_size)),
    }
}

/// Lọc theo requested-attributes, hiểu cả tên nhóm.
fn filter(all: Attrs, op: &[Attr], default: Option<&[&str]>) -> Attrs {
    let req: Vec<&str> = match op.iter().find(|a| a.name == "requested-attributes") {
        Some(a) => a.vals.iter().filter_map(|v| v.str()).collect(),
        None => default.map_or(vec!["all"], |d| d.to_vec()),
    };
    let has = |n: &str| req.contains(&n);
    let template = |n: &str| {
        let b = n.strip_suffix("-default").or(n.strip_suffix("-supported")).or(n.strip_suffix("-ready")).unwrap_or(n);
        b.starts_with("media") || JOB_ATTRS.contains(&b) && b != "job-name" && b != "ipp-attribute-fidelity" || matches!(b, "number-up" | "job-priority" | "job-sheets")
    };
    all.into_iter()
        .filter(|a| {
            let n = a.name.as_str();
            // media-col-database rất dài nên theo chuẩn chỉ trả khi được hỏi đích danh.
            if n == "media-col-database" {
                return has(n);
            }
            has(n) || has("all") || if template(n) { has("job-template") } else { has("printer-description") || has("job-description") || has("job-status") }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ten_khong_dau() {
        assert_eq!(slug("Máy in Quầy – Đà Nẵng (2)"), "may-in-quay-da-nang-2");
        assert_eq!(slug("打印机"), "may-in");
    }
    #[test]
    fn kho_giay_tu_ten() {
        assert_eq!(media_size("iso_a4_210x297mm"), Some((21000, 29700)));
        assert_eq!(media_size("na_letter_8.5x11in"), Some((21590, 27940)));
        assert_eq!(media_size("custom_80x200mm_80x200mm"), Some((8000, 20000)));
        assert_eq!(media_size("a4"), None);
    }
    #[test]
    fn ngay_gio() {
        let t = SystemTime::UNIX_EPOCH + Duration::from_secs(1_798_113_000);
        assert_eq!(date(t), Val::Date([7, 234, 12, 24, 11, 50, 0, 0, b'+', 0, 0]));
    }
    #[test]
    fn uuid_on_dinh() {
        assert_eq!(uuid("a", "b"), uuid("a", "b"));
        assert_ne!(uuid("a", "b"), uuid("a", "c"));
        assert_eq!(uuid("a", "b").len(), 36);
    }
}
