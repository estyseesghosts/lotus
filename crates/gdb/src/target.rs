//! The debug target a listener is bound to, and its register layout.

use std::io;

use serde_json::Value;

use lotus_session::supervisor::debug_target_current;
use lotus_session::supervisor::Supervisor;

use super::packet::bad;

#[derive(Clone, Debug, PartialEq, Eq, PartialOrd, Ord)]
/// A session creation the listener is bound to.
pub struct Target {
    /// Session ID.
    pub session: String,
    /// Creation time; a reused ID gets a new one.
    pub created_unix_ms: u64,
    /// Content epoch.
    pub epoch: u64,
}

impl Target {
    /// Resolve a live session into a target.
    pub fn resolve(host: &Supervisor, session: &str) -> io::Result<Self> {
        let summary = host.session_registry().summary(session)?;
        Ok(Self {
            session: summary.info.id,
            created_unix_ms: summary.info.created_unix_ms,
            epoch: summary.telemetry.epoch,
        })
    }

    /// Whether the session still has this creation and epoch.
    pub fn current(&self, host: &Supervisor) -> bool {
        debug_target_current(host, &self.session, (self.created_unix_ms, self.epoch))
    }

    pub(super) fn check(&self, host: &Supervisor) -> io::Result<()> {
        if !self.current(host) {
            return Err(io::Error::new(
                io::ErrorKind::NotConnected,
                "GDB target changed or stopped",
            ));
        }
        Ok(())
    }
}

pub(super) fn target_xml() -> String {
    let mut s = String::from("<?xml version=\"1.0\"?><!DOCTYPE target SYSTEM \"gdb-target.dtd\"><target><architecture>arm</architecture><feature name=\"org.gnu.gdb.arm.core\">");
    for i in 0..16 {
        s += &format!(
            "<reg name=\"{}\" bitsize=\"32\" regnum=\"{i}\" type=\"{}\"/>",
            match i {
                13 => "sp".into(),
                14 => "lr".into(),
                15 => "pc".into(),
                _ => format!("r{i}"),
            },
            if i == 15 {
                "code_ptr"
            } else if i == 13 {
                "data_ptr"
            } else {
                "uint32"
            }
        );
    }
    s += "<reg name=\"cpsr\" bitsize=\"32\" regnum=\"16\"/></feature><feature name=\"org.gnu.gdb.arm.vfp\">";
    for i in 0..32 {
        s += &format!(
            "<reg name=\"d{i}\" bitsize=\"64\" type=\"ieee_double\" regnum=\"{}\"/>",
            17 + i
        );
    }
    s.push_str("<reg name=\"fpscr\" bitsize=\"32\" regnum=\"49\"/></feature><feature name=\"org.lotus.arm.system\"><reg name=\"fpexc\" bitsize=\"32\" regnum=\"50\"/></feature></target>");
    s
}
pub(super) fn register_bytes(r: &Value) -> io::Result<Vec<u8>> {
    let mut values = Vec::new();
    for v in r["registers"].as_array().ok_or_else(bad)? {
        values.push(v.as_u64().ok_or_else(bad)? as u32);
    }
    if values.len() != 16 {
        return Err(bad());
    }
    values.push(r["cpsr"].as_u64().ok_or_else(bad)? as u32);
    let vfp = r["vfp"].as_array().ok_or_else(bad)?;
    if vfp.len() != 64 {
        return Err(bad());
    }
    for v in vfp {
        values.push(v.as_u64().ok_or_else(bad)? as u32);
    }
    values.push(r["fpscr"].as_u64().ok_or_else(bad)? as u32);
    values.push(r["fpexc"].as_u64().ok_or_else(bad)? as u32);
    Ok(values.into_iter().flat_map(u32::to_le_bytes).collect())
}
pub(super) fn register_range(index: u32) -> io::Result<(usize, usize)> {
    match index {
        0..=16 => Ok((index as usize * 4, 4)),
        17..=48 => Ok((68 + (index as usize - 17) * 8, 8)),
        49 => Ok((324, 4)),
        50 => Ok((328, 4)),
        _ => Err(bad()),
    }
}

#[cfg(test)]
mod tests {
    use super::super::packet::{hex, number, unhex};
    use super::*;

    #[test]
    fn register_layout_and_hostile_packets() {
        assert_eq!(register_range(50).unwrap(), (328, 4));
        assert!(register_range(51).is_err());
        assert!(unhex("é").is_err());
        assert!(unhex("0").is_err());
        assert!(number("100000000").is_err());
        assert_eq!(unhex(&hex(&[0, 128, 255])).unwrap(), [0, 128, 255]);
        assert!(target_xml().contains("org.gnu.gdb.arm.vfp"));
    }
}
