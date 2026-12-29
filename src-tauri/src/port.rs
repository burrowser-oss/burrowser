//! The local port agents reach Burrowser on. Usually [`MCP_PORT`]; when this computer does not
//! give it out, one of a few others, kept in `<data dir>/mcp-port` so agent settings stay valid.
//!
//! A port can be refused with no program on it: WSL in mirrored network mode and Hyper-V keep
//! blocks of thousands of ports to themselves. The others are therefore far apart.

use burrowser_agents::mcp_config::MCP_PORT;
use std::net::{Ipv4Addr, TcpListener};
use std::path::Path;
use std::time::{Duration, Instant};

const PORT_FILE: &str = "mcp-port";
const OTHERS: [u16; 5] = [27800, 17800, 37800, 21780, 11780];
/// A Burrowser that is just closing (restart, update) still holds its port for a moment.
const PATIENCE: Duration = Duration::from_secs(3);

/// The port the app used last, or the usual one.
pub fn read_port(dir: &Path) -> u16 {
    std::fs::read_to_string(dir.join(PORT_FILE)).ok().and_then(|t| t.trim().parse().ok()).filter(|p| *p >= 1024).unwrap_or(MCP_PORT)
}

/// The port to start on. When none is free it is the usual one, whose error then says why.
pub fn pick_port(dir: &Path) -> u16 {
    pick(dir, PATIENCE, |p| TcpListener::bind((Ipv4Addr::LOCALHOST, p)).is_ok())
}

fn pick(dir: &Path, patience: Duration, free: impl Fn(u16) -> bool) -> u16 {
    let known = read_port(dir);
    let until = Instant::now() + patience;
    loop {
        if free(known) {
            return known;
        }
        if Instant::now() >= until {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let Some(p) = std::iter::once(MCP_PORT).chain(OTHERS).find(|p| *p != known && free(*p)) else { return known };
    log::warn!("port {known} is not available, using {p}");
    if let Err(e) = std::fs::create_dir_all(dir).and_then(|_| std::fs::write(dir.join(PORT_FILE), format!("{p}\n"))) {
        log::warn!("the port could not be saved: {e}");
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::Cell;

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap()
    }

    #[test]
    fn stays_on_the_usual_port_and_writes_nothing() {
        let d = dir();
        assert_eq!(pick(d.path(), Duration::ZERO, |_| true), MCP_PORT);
        assert!(!d.path().join(PORT_FILE).exists());
    }

    #[test]
    fn moves_past_a_reserved_block_and_stays_there() {
        let d = dir();
        // what WSL reserved on a real computer
        let p = pick(d.path(), Duration::ZERO, |p| !(44620..=48715).contains(&p));
        assert_ne!(p, MCP_PORT);
        assert_eq!(read_port(d.path()), p);
        // the usual port is free again, but agents were set up with the other one
        assert_eq!(pick(d.path(), Duration::ZERO, |_| true), p);
    }

    #[test]
    fn waits_for_a_burrowser_that_is_just_closing() {
        let d = dir();
        let asked = Cell::new(0);
        let p = pick(d.path(), Duration::from_secs(2), |p| {
            asked.set(asked.get() + 1);
            p != MCP_PORT || asked.get() > 2
        });
        assert_eq!(p, MCP_PORT);
    }

    #[test]
    fn keeps_the_known_port_when_nothing_is_free() {
        let d = dir();
        assert_eq!(pick(d.path(), Duration::ZERO, |_| false), MCP_PORT);
        assert!(!d.path().join(PORT_FILE).exists());
    }

    #[test]
    fn a_damaged_file_means_the_usual_port() {
        let d = dir();
        std::fs::write(d.path().join(PORT_FILE), "abc").unwrap();
        assert_eq!(read_port(d.path()), MCP_PORT);
    }
}
