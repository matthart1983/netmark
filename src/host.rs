//! What this machine is and what state it is in. Reads only files that need no
//! root. Never collects hostnames, addresses or serial numbers.

use crate::net::sys;
use serde::{Deserialize, Serialize};
use std::net::IpAddr;
use std::path::Path;

fn read(path: impl AsRef<Path>) -> Option<String> {
    std::fs::read_to_string(path)
        .ok()
        .map(|s| s.trim().to_string())
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum LinkKind {
    Wired,
    Wifi,
    /// A tunnel such as WireGuard or tun.
    Vpn,
    /// veth, bridge and similar: any speed it reports is not real.
    Virtual,
    Loopback,
    #[default]
    Unknown,
}

/// The interface a test runs over. The name stays out of saved results.
#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
pub struct Link {
    pub kind: LinkKind,
    /// Negotiated speed, only for real wired links.
    pub speed_mbps: Option<u32>,
    pub mtu: Option<u32>,
}

/// The link that owns `local`, the address our end of the connection uses.
pub fn link_for(local: IpAddr) -> Link {
    if local.to_canonical().is_loopback() {
        return Link {
            kind: LinkKind::Loopback,
            speed_mbps: None,
            mtu: None,
        };
    }
    let Some(name) = if_addrs::get_if_addrs()
        .ok()
        .and_then(|all| all.into_iter().find(|i| i.ip() == local.to_canonical()))
        .map(|i| i.name)
    else {
        return Link::default();
    };
    link_from_sysfs(Path::new("/sys/class/net"), &name)
}

fn link_from_sysfs(root: &Path, name: &str) -> Link {
    let dir = root.join(name);
    if !dir.exists() {
        return Link::default();
    }
    let uevent = read(dir.join("uevent")).unwrap_or_default();
    let devtype = uevent
        .lines()
        .find_map(|l| l.strip_prefix("DEVTYPE="))
        .unwrap_or("");
    // 65534 is ARPHRD_NONE, which tun devices report.
    let arp_none = read(dir.join("type")).as_deref() == Some("65534");
    let kind = if devtype == "wlan" || dir.join("wireless").exists() {
        LinkKind::Wifi
    } else if devtype == "wireguard" || arp_none || dir.join("tun_flags").exists() {
        LinkKind::Vpn
    } else if dir.join("device").exists() {
        LinkKind::Wired
    } else {
        LinkKind::Virtual
    };
    let speed_mbps = (kind == LinkKind::Wired)
        .then(|| read(dir.join("speed"))?.parse::<i64>().ok())
        .flatten()
        .and_then(|s| u32::try_from(s).ok())
        // An unknown speed reads as -1, or as u32::MAX on some drivers.
        .filter(|s| *s > 0 && *s < 10_000_000);
    let mtu = read(dir.join("mtu")).and_then(|s| s.parse().ok());
    Link {
        kind,
        speed_mbps,
        mtu,
    }
}

#[derive(Debug, Clone, Default)]
struct Cpu {
    id: usize,
    busy: u64,
    /// The part of `busy` spent on interrupts, which includes network packets.
    interrupts: u64,
    total: u64,
}

/// Per-CPU ticks from `/proc/stat`, and what this process's test threads used.
#[derive(Debug, Clone, Default)]
pub struct CpuTicks {
    cpus: Vec<Cpu>,
    ours_ns: Vec<u64>,
}

/// `/proc/stat` counts in 1/100 s on every architecture we support.
const TICK_NS: f64 = 1e7;
/// Under 200 ms of ticks a single tick swings the share too far.
const MIN_TICKS: u64 = 20;
/// The share of a CPU's time the test must explain before the CPU counts as its.
const OURS: f64 = 0.8;

impl CpuTicks {
    pub fn now() -> Self {
        let cpus = read("/proc/stat")
            .map(|s| Self::parse(&s))
            .unwrap_or_default();
        Self {
            cpus,
            ours_ns: sys::used_per_cpu(),
        }
    }

    fn parse(text: &str) -> Vec<Cpu> {
        text.lines()
            .filter_map(|l| {
                let (id, rest) = l.strip_prefix("cpu")?.split_once(' ')?;
                let t: Vec<u64> = rest
                    .split_whitespace()
                    .take(8)
                    .filter_map(|x| x.parse().ok())
                    .collect();
                let at = |i: usize| t.get(i).copied().unwrap_or(0);
                let total: u64 = t.iter().sum();
                // The first line, a total for all CPUs, has no number.
                Some(Cpu {
                    id: id.parse().ok()?,
                    busy: total - at(3) - at(4),
                    interrupts: at(5) + at(6),
                    total,
                })
            })
            .collect()
    }

    /// What each CPU did since `earlier`. Empty off Linux.
    fn since(&self, earlier: &Self) -> Vec<Cpu> {
        if self.cpus.len() != earlier.cpus.len() {
            return Vec::new();
        }
        let less = |now: u64, then: u64| now.saturating_sub(then);
        self.cpus
            .iter()
            .zip(&earlier.cpus)
            .map(|(n, t)| Cpu {
                id: n.id,
                busy: less(n.busy, t.busy),
                interrupts: less(n.interrupts, t.interrupts),
                total: less(n.total, t.total),
            })
            .collect()
    }

    /// (busiest CPU, all CPUs) as 0..1 since `earlier`. `None` off Linux.
    pub fn busy_since(&self, earlier: &Self) -> Option<(f64, f64)> {
        let cpus = self.since(earlier);
        let top = cpus
            .iter()
            .filter(|c| c.total >= MIN_TICKS)
            .map(|c| c.busy as f64 / c.total as f64);
        let top = top.fold(0.0, f64::max);
        let (busy, total) = cpus
            .iter()
            .fold((0, 0), |s, c| (s.0 + c.busy, s.1 + c.total));
        (total > 0).then_some((top, busy as f64 / total as f64))
    }

    /// Like the first number above, but only for CPUs whose time went mostly on
    /// our test threads and on interrupts. Another program's CPU never counts.
    pub fn busiest_ours(&self, earlier: &Self) -> Option<f64> {
        let cpus = self.since(earlier);
        let ours = |c: &Cpu| {
            let at = |t: &Self| t.ours_ns.get(c.id).copied().unwrap_or(0);
            let threads = at(self).saturating_sub(at(earlier)) as f64 / TICK_NS;
            (threads + c.interrupts as f64) / c.total as f64
        };
        (!cpus.is_empty()).then(|| {
            cpus.iter()
                .filter(|c| c.total >= MIN_TICKS && ours(c) >= OURS)
                .map(|c| c.busy as f64 / c.total as f64)
                .fold(0.0, f64::max)
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct System {
    pub os: String,
    pub arch: String,
    pub kernel: Option<String>,
    pub cpu_model: Option<String>,
    pub cpus: usize,
    pub tcp_congestion: Option<String>,
}

impl System {
    /// A description that came over the network, safe to print on a terminal.
    pub fn printable(mut self) -> Self {
        let clean = crate::net::client::printable;
        self.os = clean(&self.os);
        self.arch = clean(&self.arch);
        for s in [
            &mut self.kernel,
            &mut self.cpu_model,
            &mut self.tcp_congestion,
        ] {
            *s = s.as_deref().map(clean);
        }
        self
    }

    pub fn read() -> Self {
        let cpu_model = read("/proc/cpuinfo").and_then(|s| {
            s.lines().find_map(|l| {
                let (k, v) = l.split_once(':')?;
                (k.trim() == "model name").then(|| v.trim().to_string())
            })
        });
        Self {
            os: std::env::consts::OS.into(),
            arch: std::env::consts::ARCH.into(),
            kernel: read("/proc/sys/kernel/osrelease"),
            cpu_model,
            cpus: std::thread::available_parallelism().map_or(1, |n| n.get()),
            tcp_congestion: read("/proc/sys/net/ipv4/tcp_congestion_control"),
        }
    }
}

/// `Some(true)` when a mains supply exists and none is online.
fn on_battery(root: &Path) -> Option<bool> {
    let (mut mains, mut online) = (false, false);
    for entry in std::fs::read_dir(root).ok()?.flatten() {
        if read(entry.path().join("type")).as_deref() == Some("Mains") {
            mains = true;
            online |= read(entry.path().join("online")).as_deref() == Some("1");
        }
    }
    mains.then_some(!online)
}

/// Something the reader should know about a result. Saved as its text alone.
#[derive(Debug, Clone, PartialEq)]
pub struct Note {
    pub label: &'static str,
    pub text: String,
}

impl Note {
    pub fn new(label: &'static str, text: impl Into<String>) -> Self {
        Self {
            label,
            text: text.into(),
        }
    }
}

impl Serialize for Note {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&self.text)
    }
}

/// Things worth telling the user before a run. None of them stops it.
pub fn power_warnings() -> Vec<Note> {
    let mut out = Vec::new();
    if on_battery(Path::new("/sys/class/power_supply")) == Some(true) {
        out.push(Note::new(
            "battery",
            "This machine is on battery, which can slow it down.",
        ));
    }
    if read("/sys/firmware/acpi/platform_profile").is_some_and(|p| p == "low-power" || p == "quiet")
    {
        out.push(Note::new(
            "power saving",
            "This machine is in a power-saving mode.",
        ));
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ticks(text: &str, ours_ns: &[u64]) -> CpuTicks {
        CpuTicks {
            cpus: CpuTicks::parse(text),
            ours_ns: ours_ns.to_vec(),
        }
    }

    #[test]
    fn cpu_ticks() {
        let a = ticks(
            "cpu  9 9 9 9\ncpu0 10 0 0 90 0 0 0 0 0 0\ncpu1 0 0 0 100 0 0 0 0\nintr 5\n",
            &[],
        );
        let b = ticks(
            "cpu  9 9 9 9\ncpu0 110 0 0 90 0 0 0 0 0 0\ncpu1 0 0 0 200 0 0 0 0\n",
            &[],
        );
        assert_eq!(b.busy_since(&a), Some((1.0, 0.5)));
        assert_eq!(b.busy_since(&CpuTicks::default()), None);
        assert_eq!(b.busiest_ours(&CpuTicks::default()), None);
    }

    #[test]
    fn only_our_own_work_counts() {
        // CPU 0 is offline, so CPU 2 is the second line, not the third.
        let idle = ticks("cpu1 0 0 0 0 0 0 0 0\ncpu2 0 0 0 0 0 0 0 0\n", &[0, 0, 0]);
        let full = "cpu1 0 0 0 100 0 0 0 0\ncpu2 0 0 100 0 0 0 0 0\n";
        let s = |ticks: u64| 10_000_000 * ticks;
        // Someone else filled CPU 2; we used a little of it, or a lot of CPU 1.
        assert_eq!(ticks(full, &[0, 0, s(10)]).busiest_ours(&idle), Some(0.0));
        assert_eq!(ticks(full, &[0, s(100), 0]).busiest_ours(&idle), Some(0.0));
        // Our threads filled it, alone or with the interrupts they caused.
        assert_eq!(ticks(full, &[0, 0, s(98)]).busiest_ours(&idle), Some(1.0));
        let shared = "cpu1 0 0 0 100 0 0 0 0\ncpu2 0 0 40 0 0 0 60 0\n";
        assert_eq!(ticks(shared, &[0, 0, s(40)]).busiest_ours(&idle), Some(1.0));
    }

    #[test]
    fn sysfs_link_kinds() {
        let root = std::env::temp_dir().join(format!("netmark-sysfs-{}", std::process::id()));
        let make = |name: &str, files: &[(&str, &str)], device: bool| {
            let d = root.join(name);
            std::fs::create_dir_all(&d).unwrap();
            for (f, v) in files {
                std::fs::write(d.join(f), v).unwrap();
            }
            if device {
                std::fs::create_dir_all(d.join("device")).unwrap();
            }
        };
        make(
            "eth",
            &[("speed", "2500\n"), ("mtu", "1500\n"), ("type", "1\n")],
            true,
        );
        make("down", &[("speed", "-1\n"), ("type", "1\n")], true);
        make("wl", &[("uevent", "DEVTYPE=wlan\n"), ("type", "1\n")], true);
        make(
            "wg",
            &[("uevent", "DEVTYPE=wireguard\n"), ("type", "65534\n")],
            false,
        );
        make("veth", &[("speed", "10000\n"), ("type", "1\n")], false);
        let l = |n| link_from_sysfs(&root, n);
        assert_eq!(
            l("eth"),
            Link {
                kind: LinkKind::Wired,
                speed_mbps: Some(2500),
                mtu: Some(1500)
            }
        );
        assert_eq!(l("down").speed_mbps, None);
        assert_eq!(l("wl").kind, LinkKind::Wifi);
        assert_eq!(l("wg").kind, LinkKind::Vpn);
        assert_eq!(
            (l("veth").kind, l("veth").speed_mbps),
            (LinkKind::Virtual, None)
        );
        assert_eq!(l("missing").kind, LinkKind::Unknown);
        std::fs::remove_dir_all(&root).unwrap();
    }
}
