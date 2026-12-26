//! Just enough PE parsing to reach the resource directory. Read-only, no rewriting of headers.

use std::fs;
use std::io;
use std::path::Path;

pub const RT_MENU: u32 = 4;
pub const RT_DIALOG: u32 = 5;
pub const RT_STRING: u32 = 6;

#[derive(Clone, Debug)]
pub struct Section {
    pub name: String,
    pub va: u32,
    pub vsize: u32,
    pub raw_size: u32,
    pub raw_ptr: u32,
}

pub struct Pe {
    pub data: Vec<u8>,
    pub sections: Vec<Section>,
    pub rsrc_off: usize,
    pub rsrc_end: usize,
    // 以下三项解析出来便于排查/将来按架构做差异化处理，当前流程用不到
    #[allow(dead_code)]
    pub machine: u16,
    #[allow(dead_code)]
    pub timestamp: u32,
    #[allow(dead_code)]
    pub is_64: bool,
}

#[inline]
pub fn rd_u16(d: &[u8], o: usize) -> Option<u16> {
    if o.checked_add(2)? <= d.len() {
        Some(u16::from_le_bytes([d[o], d[o + 1]]))
    } else {
        None
    }
}

#[inline]
pub fn rd_u32(d: &[u8], o: usize) -> Option<u32> {
    if o.checked_add(4)? <= d.len() {
        Some(u32::from_le_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]]))
    } else {
        None
    }
}

impl Pe {
    pub fn load(path: &Path) -> io::Result<Pe> {
        let data = fs::read(path)?;
        Pe::from_bytes(data)
    }

    pub fn from_bytes(data: Vec<u8>) -> io::Result<Pe> {
        let bad = |m: &str| io::Error::new(io::ErrorKind::InvalidData, m.to_string());
        let e_lfanew = rd_u32(&data, 0x3C).ok_or_else(|| bad("not a PE file (no e_lfanew)"))? as usize;
        if data.get(e_lfanew..e_lfanew + 4) != Some(b"PE\0\0".as_ref()) {
            return Err(bad("not a PE file (bad signature)"));
        }
        let machine = rd_u16(&data, e_lfanew + 4).ok_or_else(|| bad("truncated COFF header"))?;
        let nsec = rd_u16(&data, e_lfanew + 6).ok_or_else(|| bad("truncated COFF header"))? as usize;
        let timestamp = rd_u32(&data, e_lfanew + 8).ok_or_else(|| bad("truncated COFF header"))?;
        let opt_size = rd_u16(&data, e_lfanew + 20).ok_or_else(|| bad("truncated COFF header"))? as usize;
        let opt_magic = rd_u16(&data, e_lfanew + 24).unwrap_or(0);
        let is_64 = opt_magic == 0x20b;

        let sec0 = e_lfanew + 24 + opt_size;
        let mut sections = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let o = sec0 + i * 40;
            let name_raw = data
                .get(o..o + 8)
                .ok_or_else(|| bad("truncated section table"))?;
            let name = String::from_utf8_lossy(name_raw)
                .trim_end_matches('\u{0}')
                .to_string();
            sections.push(Section {
                name,
                vsize: rd_u32(&data, o + 8).unwrap_or(0),
                va: rd_u32(&data, o + 12).unwrap_or(0),
                raw_size: rd_u32(&data, o + 16).unwrap_or(0),
                raw_ptr: rd_u32(&data, o + 20).unwrap_or(0),
            });
        }

        let rsrc = sections
            .iter()
            .find(|s| s.name == ".rsrc")
            .ok_or_else(|| bad("no .rsrc section (nothing to localize)"))?;

        Ok(Pe {
            data,
            rsrc_off: rsrc.raw_ptr as usize,
            rsrc_end: (rsrc.raw_ptr as usize).saturating_add(rsrc.raw_size as usize),
            sections,
            machine,
            timestamp,
            is_64,
        })
    }

    pub fn rva2off(&self, rva: u32) -> Option<usize> {
        for s in &self.sections {
            let start = s.va;
            let end = s.va.checked_add(s.vsize.max(s.raw_size))?;
            if rva >= start && rva < end {
                return Some((rva - start + s.raw_ptr) as usize);
            }
        }
        None
    }

    #[allow(dead_code)]
    pub fn arch(&self) -> &'static str {
        match self.machine {
            0x014c => "x86",
            0x8664 => "x64",
            0xaa64 => "arm64",
            0x01c4 => "arm",
            _ => "unknown",
        }
    }

    /// walk the resource tree, returning every leaf (type / name / data offset / size)
    pub fn leaves(&self) -> Vec<Leaf> {
        let mut out = Vec::new();
        let base = self.rsrc_off;
        self.walk(base, &[], &mut out, 0);
        out
    }

    fn walk(&self, dir: usize, chain: &[String], out: &mut Vec<Leaf>, depth: usize) {
        if depth > 4 || dir == 0 {
            return;
        }
        let n_named = match rd_u16(&self.data, dir + 12) {
            Some(v) => v as usize,
            None => return,
        };
        let n_id = match rd_u16(&self.data, dir + 14) {
            Some(v) => v as usize,
            None => return,
        };
        let count = n_named + n_id;
        if count == 0 || count > 4096 {
            return;
        }

        for i in 0..count {
            let e = dir + 16 + i * 8;
            let name_field = match rd_u32(&self.data, e) {
                Some(v) => v,
                None => return,
            };
            let data_field = match rd_u32(&self.data, e + 4) {
                Some(v) => v,
                None => return,
            };

            let name = if name_field & 0x8000_0000 != 0 {
                let no = self.rsrc_off + (name_field & 0x7FFF_FFFF) as usize;
                match rd_u16(&self.data, no) {
                    Some(len) if len > 0 && len <= 512 => {
                        let b0 = no + 2;
                        let b1 = b0 + len as usize * 2;
                        match self.data.get(b0..b1) {
                            Some(slice) => decode_utf16(slice),
                            None => String::new(),
                        }
                    }
                    _ => String::new(),
                }
            } else {
                name_field.to_string()
            };

            let mut next_chain = chain.to_vec();
            next_chain.push(name);

            if data_field & 0x8000_0000 != 0 {
                let sub = self.rsrc_off + (data_field & 0x7FFF_FFFF) as usize;
                self.walk(sub, &next_chain, out, depth + 1);
            } else {
                let de = self.rsrc_off + data_field as usize;
                let doff_rva = match rd_u32(&self.data, de) {
                    Some(v) => v,
                    None => continue,
                };
                let size = rd_u32(&self.data, de + 4).unwrap_or(0) as usize;
                if let Some(off) = self.rva2off(doff_rva) {
                    if let Ok(typ) = next_chain[0].parse::<u32>() {
                        out.push(Leaf {
                            typ,
                            name: next_chain.get(1).cloned().unwrap_or_default(),
                            lang: next_chain
                                .get(2)
                                .and_then(|s| s.parse::<u32>().ok())
                                .unwrap_or(0),
                            off,
                            size,
                        });
                    }
                }
            }
        }
    }
}

#[derive(Clone, Debug)]
pub struct Leaf {
    pub typ: u32,
    pub name: String,
    /// 资源语言 ID：0x0409 英文、0x0411 日语、0x0809 英式英语……
    /// µVision 在中文系统上只会加载 0x0409（Windows 的语言回落顺序），
    /// 其余语种是 Arm 自己做的本地化副本，动它既无用又有风险。
    pub lang: u32,
    pub off: usize,
    pub size: usize,
}

pub fn decode_utf16(bytes: &[u8]) -> String {
    let mut units: Vec<u16> = Vec::with_capacity(bytes.len() / 2);
    let mut i = 0;
    while i + 1 < bytes.len() {
        units.push(u16::from_le_bytes([bytes[i], bytes[i + 1]]));
        i += 2;
    }
    String::from_utf16_lossy(&units)
}

/// read a NUL-terminated UTF-16 string starting at `off`; returns (text, units, next_off)
pub fn read_utf16z(d: &[u8], off: usize, limit: usize) -> Option<(String, usize, usize)> {
    let mut units: Vec<u16> = Vec::new();
    let mut p = off;
    let end = off.checked_add(limit)?;
    while p + 1 < d.len() && p < end {
        let u = u16::from_le_bytes([d[p], d[p + 1]]);
        if u == 0 {
            return Some((String::from_utf16_lossy(&units), units.len(), p + 2));
        }
        if units.len() > 4096 {
            return None;
        }
        units.push(u);
        p += 2;
    }
    None
}

/// capacity in UTF-16 units before the next NUL, used when a string is not NUL-terminated
pub fn utf16_len(s: &str) -> usize {
    s.encode_utf16().count()
}
