//! Tự giới thiệu máy in trong mạng LAN (Bonjour) để iPhone, Mac, Android và Windows tự thấy.
use crate::server::{make_model, urf, Printer};
use mdns_sd::{IfKind, ServiceDaemon, ServiceInfo};
use std::sync::Arc;

pub struct Mdns {
    d: ServiceDaemon,
    names: Vec<String>,
}

/// Tên hiển thị; một nhãn DNS tối đa 63 byte.
pub fn instance(printer: &str, host: &str) -> String {
    let mut s = format!("{printer} @ {host}");
    while s.len() > 63 {
        s.pop();
    }
    s.replace('.', " ")
}

impl Mdns {
    pub fn start() -> Option<Mdns> {
        match ServiceDaemon::new() {
            Ok(d) => {
                // Máy chủ chỉ nghe IPv4 nên không quảng bá IPv6.
                let _ = d.disable_interface(IfKind::IPv6);
                Some(Mdns { d, names: vec![] })
            }
            Err(e) => {
                crate::log(&format!("Không bật được Bonjour: {e}. Máy khác vẫn thêm được bằng địa chỉ."));
                None
            }
        }
    }

    pub fn publish(&mut self, list: &[Arc<Printer>], host: &str, port: u16) {
        for n in self.names.drain(..) {
            let _ = self.d.unregister(&n);
        }
        let label: String = crate::server::slug(host).chars().take(50).collect();
        for p in list {
            let c = &p.caps;
            let tf = |b: bool| if b { "T" } else { "F" }.to_string();
            let model = make_model(c);
            let txt = [
                ("txtvers", "1".to_string()),
                ("qtotal", "1".into()),
                ("rp", format!("ipp/print/{}", p.id)),
                ("ty", model.clone()),
                ("product", format!("({model})")),
                ("note", if c.location.is_empty() { host.to_string() } else { c.location.clone() }),
                ("pdl", "image/pwg-raster,image/urf,image/jpeg".into()),
                ("URF", urf(c)),
                ("Color", tf(c.color)),
                ("Duplex", tf(c.duplex)),
                ("UUID", p.uuid.clone()),
                ("adminurl", format!("http://9print-{label}.local:{port}/")),
                ("priority", "50".into()),
                ("kind", "document".into()),
                ("PaperMax", "legal-A4".into()),
                ("air", "none".into()),
            ];
            let host_name = format!("9print-{label}.local.");
            // "_universal" là nhãn AirPrint tìm kiếm.
            match ServiceInfo::new("_universal._sub._ipp._tcp.local.", &instance(&c.name, host), &host_name, "", port, &txt[..]) {
                Ok(i) => {
                    let i = i.enable_addr_auto();
                    let full = i.get_fullname().to_string();
                    match self.d.register(i) {
                        Ok(()) => self.names.push(full),
                        Err(e) => crate::log(&format!("Không quảng bá được {}: {e}", c.name)),
                    }
                }
                Err(e) => crate::log(&format!("Không quảng bá được {}: {e}", c.name)),
            }
        }
    }

    pub fn stop(mut self) {
        for n in self.names.drain(..) {
            if let Ok(r) = self.d.unregister(&n) {
                let _ = r.recv_timeout(std::time::Duration::from_millis(300));
            }
        }
        let _ = self.d.shutdown();
    }
}
