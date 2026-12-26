//! 全局配置：`C:\ProgramData\Keil5Toolbox\config.json`
//!
//! 刻意放在 ProgramData 而不是 exe 旁边：exe 常被拷到桌面/U 盘/安装目录，
//! 配置跟着 exe 走会丢；ProgramData 是 Windows 上"与程序位置无关"的既定位置。
//! 如果 ProgramData 不可写（普通用户没有建目录权限时会这样），自动回退到
//! `%LOCALAPPDATA%\Keil5Toolbox\config.json`，界面里显示实际生效的路径。

use crate::mcp::{parse_json, J};
use std::path::PathBuf;

pub const DEFAULT_PORT: u16 = 8787;

#[derive(Clone, Debug)]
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
    /// 匿名使用统计（默认关闭）
    pub telemetry_enabled: bool,
    /// 统计接收端，留空表示不发送
    pub telemetry_endpoint: String,
    /// 匿名安装标识（首次保存时生成，可随时清空）
    pub telemetry_client: String,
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
            telemetry_enabled: false,
            telemetry_endpoint: String::new(),
            telemetry_client: String::new(),
        }
    }
}

impl Config {
    /// ProgramData 下的权威位置
    pub fn primary_path() -> PathBuf {
        PathBuf::from(r"C:\ProgramData\Keil5Toolbox").join("config.json")
    }

    /// 回退位置
    pub fn fallback_path() -> PathBuf {
        let base = std::env::var("LOCALAPPDATA").unwrap_or_else(|_| r"C:\Users\Public".to_string());
        PathBuf::from(base).join("Keil5Toolbox").join("config.json")
    }

    /// 实际生效的配置文件（已存在的优先，其次能写的 ProgramData，最后回退）
    pub fn path() -> PathBuf {
        let p = Self::primary_path();
        if p.exists() {
            return p;
        }
        let f = Self::fallback_path();
        if f.exists() {
            return f;
        }
        p
    }

    pub fn load() -> Config {
        let mut cfg = Config::default();
        for p in [Self::primary_path(), Self::fallback_path()] {
            if let Ok(s) = std::fs::read_to_string(&p) {
                if Self::apply_json(&mut cfg, &s) {
                    return cfg;
                }
            }
        }
        cfg
    }

    fn apply_json(cfg: &mut Config, s: &str) -> bool {
        let j = match parse_json(s) {
            Some(j) => j,
            None => return false,
        };
        if let Some(v) = j.get("uv4") {
            cfg.uv4 = v.as_str().to_string();
        }
        if let Some(v) = j.get("mcp") {
            if let Some(x) = v.get("enabled") {
                cfg.mcp_enabled = x.as_bool();
            }
            if let Some(x) = v.get("host") {
                let h = x.as_str();
                if !h.is_empty() {
                    cfg.mcp_host = h.to_string();
                }
            }
            if let Some(x) = v.get("port") {
                let p = x.as_i64();
                if p > 0 && p < 65536 {
                    cfg.mcp_port = p as u16;
                }
            }
        }
        if let Some(v) = j.get("autostart") {
            cfg.autostart = v.as_bool();
        }
        if let Some(v) = j.get("minimize_to_tray") {
            cfg.minimize_to_tray = v.as_bool();
        }
        if let Some(v) = j.get("telemetry") {
            if let Some(x) = v.get("enabled") {
                cfg.telemetry_enabled = x.as_bool();
            }
            if let Some(x) = v.get("endpoint") {
                cfg.telemetry_endpoint = x.as_str().to_string();
            }
            if let Some(x) = v.get("client") {
                cfg.telemetry_client = x.as_str().to_string();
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
                    ("client".into(), J::Str(self.telemetry_client.clone())),
                ]),
            ),
        ])
        .to_json()
    }

    /// 返回真正写入的路径
    pub fn save(&self) -> std::io::Result<PathBuf> {
        let body = self.to_json();
        let p = Self::primary_path();
        if let Some(dir) = p.parent() {
            if std::fs::create_dir_all(dir).is_ok() {
                if std::fs::write(&p, body.as_bytes()).is_ok() {
                    return Ok(p);
                }
            }
        }
        let f = Self::fallback_path();
        if let Some(dir) = f.parent() {
            std::fs::create_dir_all(dir)?;
        }
        std::fs::write(&f, body.as_bytes())?;
        Ok(f)
    }

    /// 生成一个匿名标识（时间戳 + 进程号 + 目标路径散列，不含任何个人信息）
    pub fn new_client_id() -> String {
        use std::time::{SystemTime, UNIX_EPOCH};
        let t = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0);
        let mut h: u64 = 0xcbf2_9ce4_8422_2325;
        for b in format!("{}-{}-{}", t, std::process::id(), std::env::consts::ARCH).bytes() {
            h ^= b as u64;
            h = h.wrapping_mul(0x0000_0100_0000_01b3);
        }
        format!("{:016x}{:08x}", h, (t as u32))
    }
}