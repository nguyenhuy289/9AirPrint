//! Cấu hình `khoá = giá trị` trong %APPDATA%\9AirPrint\config.ini
use std::path::PathBuf;

#[derive(Clone, Debug, PartialEq)]
pub struct Config {
    pub port: u16,
    pub share: Vec<String>,
    pub hide: Vec<String>,
    /// Đã hỏi mở tường lửa chưa.
    pub firewall: bool,
}

pub fn dir() -> PathBuf {
    let base = std::env::var_os("APPDATA").map(PathBuf::from).unwrap_or_else(std::env::temp_dir);
    base.join("9AirPrint")
}

impl Config {
    pub fn load() -> Config {
        let raw = std::fs::read(dir().join("config.ini")).unwrap_or_default();
        Config::parse(&String::from_utf8_lossy(&raw))
    }

    pub fn parse(t: &str) -> Config {
        let mut c = Config { port: 631, share: vec![], hide: vec![], firewall: false };
        let list = |v: &str| v.split('|').map(|s| s.trim().to_string()).filter(|s| !s.is_empty()).collect();
        for l in t.trim_start_matches('\u{feff}').lines() {
            let l = l.trim();
            if l.starts_with(';') {
                continue;
            }
            let Some((k, v)) = l.split_once('=') else { continue };
            match k.trim() {
                "cong" => c.port = v.trim().parse().ok().filter(|p| *p > 0).unwrap_or(631),
                "chia_se" => c.share = list(v),
                "khong_chia_se" => c.hide = list(v),
                "da_mo_tuong_lua" => c.firewall = v.trim() == "1",
                _ => {}
            }
        }
        c
    }

    pub fn render(&self) -> String {
        format!(
            "\u{feff}; Cấu hình 9AirPrint. Sửa xong thì thoát ở khay rồi mở lại.\r\n\
             ; Nhiều máy in cách nhau bằng dấu |\r\n\
             cong = {}\r\nchia_se = {}\r\nkhong_chia_se = {}\r\nda_mo_tuong_lua = {}\r\n",
            self.port, self.share.join(" | "), self.hide.join(" | "), self.firewall as u8
        )
    }

    pub fn save(&self) {
        let _ = std::fs::create_dir_all(dir());
        if let Err(e) = std::fs::write(dir().join("config.ini"), self.render()) {
            crate::log(&format!("Không ghi được cấu hình: {e}"));
        }
    }

    pub fn is_shared(&self, name: &str, is_virtual: bool) -> bool {
        let has = |l: &[String]| l.iter().any(|x| x.eq_ignore_ascii_case(name));
        has(&self.share) || (!is_virtual && !has(&self.hide))
    }

    pub fn toggle(&mut self, name: &str, is_virtual: bool) {
        let on = !self.is_shared(name, is_virtual);
        self.share.retain(|x| !x.eq_ignore_ascii_case(name));
        self.hide.retain(|x| !x.eq_ignore_ascii_case(name));
        match (on, is_virtual) {
            (true, true) => self.share.push(name.into()),
            (false, false) => self.hide.push(name.into()),
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn luu_roi_doc_lai() {
        let mut c = Config::parse("cong = 8631");
        assert!(c.is_shared("Canon", false) && !c.is_shared("Print to PDF", true));
        c.toggle("Canon", false);
        c.toggle("Print to PDF", true);
        assert!(!c.is_shared("Canon", false) && c.is_shared("Print to PDF", true));
        assert_eq!(Config::parse(&c.render()), c);
        c.toggle("Canon", false);
        assert!(c.is_shared("canon", false));
    }
}
