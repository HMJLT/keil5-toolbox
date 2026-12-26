//! 配置读取顺序：显式指定文件、本用户已有配置、ProgramData。
//! 统计默认开启；未填写接收地址时不产生任何网络请求。
use crate::mcp::{parse_json, J};
use std::io::{self, Write};
use std::path::Path;
use std::path::PathBuf;

pub const DEFAULT_PORT: u16 = 8787;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// 上次选择的 µVision 可执行文件
    pub uv4: String,
    /// MCP HTTP 服务是否随工具启动
    pub mcp_enabled: bool,
    pub mcp_host: String,
    pub mcp_port: u16,
    /// 开机自启动（写 HKCU\Software\Microsoft\Windows\CurrentVersion\Run）
    pub autostart: bool,
    /// 最小化时收进托盘
    pub minimize_to_tray: bool,
    /// 匿名使用统计（默认开启，可随时关闭）
    pub telemetry_enabled: bool,
    /// 统计接收端，留空表示不发送
    pub telemetry_endpoint: String,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            uv4: String::new(),
            mcp_enabled: false,
            mcp_host: "127.0.0.1".to_string(),
            mcp_port: DEFAULT_PORT,
            autostart: false,
            minimize_to_tray: false,
            telemetry_enabled: true,
            telemetry_endpoint: String::new(),
        }
    }
}

impl Config {
    fn explicit_path() -> Option<PathBuf> {
        std::env::var_os("KEIL5_TOOLBOX_CONFIG")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
    }

    pub fn primary_path() -> PathBuf {
        let base = std::env::var_os("ProgramData")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from(r"C:\ProgramData"));
        base.join("Keil5Toolbox").join("config.json")
    }

    fn user_path() -> Option<PathBuf> {
        std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .map(|p| p.join("Keil5Toolbox").join("config.json"))
    }

    pub fn path() -> PathBuf {
        Self::explicit_path()
            .or_else(|| Self::user_path().filter(|p| p.exists()))
            .unwrap_or_else(Self::primary_path)
    }

    pub fn load() -> Config {
        let path = Self::path();
        let Ok(s) = std::fs::read_to_string(&path) else {
            return Self::default();
        };
        let mut cfg = Self::default();
        if !Self::apply_json(&mut cfg, &s) {
            return Self::default();
        }
        cfg
    }

    fn apply_json(cfg: &mut Config, s: &str) -> bool {
        let j = match parse_json(s) {
            Some(j @ J::Obj(_)) => j,
            _ => return false,
        };
        if let Some(v) = j.get("uv4") {
            cfg.uv4 = v.as_str().to_string();
        }
        if let Some(v) = j.get("mcp") {
            if let Some(J::Bool(b)) = v.get("enabled") {
                cfg.mcp_enabled = *b;
            }
            if let Some(J::Num(p)) = v.get("port") {
                if p.fract() == 0.0 && (1.0..=65535.0).contains(p) {
                    cfg.mcp_port = *p as u16;
                }
            }
        }
        if let Some(J::Bool(b)) = j.get("autostart") {
            cfg.autostart = *b;
        }
        if let Some(J::Bool(b)) = j.get("minimize_to_tray") {
            cfg.minimize_to_tray = *b;
        }
        if let Some(v) = j.get("telemetry") {
            if let Some(J::Bool(b)) = v.get("enabled") {
                cfg.telemetry_enabled = *b;
            }
            if let Some(x) = v.get("endpoint") {
                cfg.telemetry_endpoint = x.as_str().to_string();
            }
        }
        true
    }

    fn to_json(&self) -> String {
        J::Obj(vec![
            ("uv4".into(), J::Str(self.uv4.clone())),
            (
                "mcp".into(),
                J::Obj(vec![
                    ("enabled".into(), J::Bool(self.mcp_enabled)),
                    ("host".into(), J::Str(self.mcp_host.clone())),
                    ("port".into(), J::Num(self.mcp_port as f64)),
                ]),
            ),
            ("autostart".into(), J::Bool(self.autostart)),
            ("minimize_to_tray".into(), J::Bool(self.minimize_to_tray)),
            (
                "telemetry".into(),
                J::Obj(vec![
                    ("enabled".into(), J::Bool(self.telemetry_enabled)),
                    ("endpoint".into(), J::Str(self.telemetry_endpoint.clone())),
                ]),
            ),
        ])
        .to_json()
    }

    pub fn save(&self) -> io::Result<PathBuf> {
        let body = self.to_json();
        if let Some(p) = Self::explicit_path() {
            return save_to(&p, &body);
        }
        let user = Self::user_path();
        // 已经有个人配置的沿用个人目录，其余统一写到 ProgramData，保证单机配置只有一份。
        if user.as_ref().is_some_and(|p| p.exists()) {
            let p =
                user.ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "未找到用户配置目录"))?;
            return save_to(&p, &body);
        }
        save_to(&Self::primary_path(), &body).or_else(|err| match user {
            Some(p) => save_to(&p, &body),
            None => Err(err),
        })
    }
}

fn save_to(path: &Path, body: &str) -> io::Result<PathBuf> {
    let dir = path
        .parent()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "配置路径无效"))?;
    std::fs::create_dir_all(dir)?;
    let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&tmp)?;
    let result = (|| {
        file.write_all(body.as_bytes())?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result.map(|_| path.to_owned())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn config_roundtrip() {
        let cfg = Config {
            uv4: r"D:\开发 1\UV4.exe".into(),
            mcp_port: 9090,
            minimize_to_tray: true,
            mcp_enabled: true,
            ..Default::default()
        };
        let mut next = Config::default();
        assert!(Config::apply_json(&mut next, &cfg.to_json()));
        assert_eq!(cfg, next);
    }

    #[test]
    fn invalid_settings_do_not_enable_network_features() {
        for p in ["0", "-1", "65536", "80.5"] {
            let mut cfg = Config::default();
            let raw=r#"{"mcp":{"host":"0.0.0.0","enabled":"yes","port":PORT},"telemetry":{"enabled":1}}"#.replace("PORT", p);
            assert!(Config::apply_json(&mut cfg, &raw));
            assert_eq!(cfg, Config::default());
        }
        assert!(!Config::apply_json(&mut Config::default(), "[]"));
    }
}
