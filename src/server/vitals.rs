//! How a Linux server is doing: one small script reads `/proc` every couple
//! of seconds, and its lines are turned here into rates, shares and the list
//! of processes. The server does as little as it can (no `top`, no agent);
//! the arithmetic is done on this side.

use std::collections::HashMap;

/// Seconds between samples.
pub const EVERY: u64 = 2;

/// Prints a sample every [`EVERY`] seconds as `@section` lines. What changes
/// slowly or costs more (disks, command lines, ports) comes each fifth time.
pub fn script() -> String {
    format!(
        r#"LC_ALL=C; export LC_ALL
PATH=$PATH:/usr/sbin:/sbin
[ -r /proc/stat ] || {{ echo "The monitor reads /proc, which only Linux servers have." >&2; exit 1; }}
echo "@host $(uname -n)"
echo "@kernel $(uname -sr)"
echo "@os $(. /etc/os-release 2>/dev/null; echo "$PRETTY_NAME")"
echo "@page $(getconf PAGESIZE 2>/dev/null || echo 4096)"
n=0
while :; do
echo @now
cat /proc/uptime
awk '/^cpu/{{print}} /^ctxt/{{exit}}' /proc/stat
echo @load
cat /proc/loadavg
echo @mem
awk '/^(MemTotal|MemFree|MemAvailable|Buffers|Cached|SwapTotal|SwapFree):/{{print $1, $2}}' /proc/meminfo
echo @net
cat /proc/net/dev
echo @io
cat /proc/diskstats 2>/dev/null
echo @tasks
cat /proc/[0-9]*/stat 2>/dev/null | awk '{{i=match($0,/\)[^)]*$/); split(substr($0,i+2),f," "); o=index($0,"("); if (f[1]!="Z") print $1, f[12]+f[13], f[22], substr($0,o+1,i-o-1)}}'
if [ $((n % 5)) = 0 ]; then
echo @disks
df -Pkl 2>/dev/null || timeout 5 df -Pk 2>/dev/null
echo @commands
{{ ps -eo pid,user,args 2>/dev/null || ps -o pid,user,args; }} | cut -c1-300
echo @ports
ss -tulnp 2>/dev/null || netstat -tulnp 2>/dev/null
fi
echo @end
n=$((n + 1))
[ $n = 1 ] && sleep 1 || sleep {EVERY}
done"#
    )
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Host {
    pub name: String,
    pub kernel: String,
    pub os: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Disk {
    pub mount: String,
    /// Bytes.
    pub total: u64,
    pub used: u64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Task {
    pub pid: u32,
    /// Percent of one core, as `top` shows it.
    pub cpu: f32,
    /// Bytes in memory.
    pub memory: u64,
    pub name: String,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Port {
    pub protocol: String,
    pub address: String,
    pub port: u16,
    /// Who listens (empty: the login may not see it).
    pub process: String,
    pub pid: Option<u32>,
}

#[derive(Clone, Debug, Default)]
pub struct Sample {
    pub uptime: f64,
    pub cores: usize,
    /// Percent of all cores; `None` until two samples can be compared.
    pub cpu: Option<f32>,
    pub load: [f32; 3],
    /// Bytes.
    pub mem_total: u64,
    pub mem_used: u64,
    pub swap_total: u64,
    pub swap_used: u64,
    /// Bytes per second.
    pub received: f64,
    pub sent: f64,
    pub read: f64,
    pub written: f64,
    pub tasks: Vec<Task>,
}

/// The counters rates are worked out from.
#[derive(Default)]
struct Counters {
    uptime: f64,
    busy: u64,
    total: u64,
    received: u64,
    sent: u64,
    read: u64,
    written: u64,
    ticks: HashMap<u32, u64>,
}

#[derive(Default, Clone, Copy, PartialEq)]
enum Section {
    #[default]
    None,
    Now,
    Load,
    Mem,
    Net,
    Io,
    Tasks,
    Disks,
    Commands,
    Ports,
}

/// Reads the script's lines, one sample after another.
#[derive(Default)]
pub struct Reader {
    pub host: Host,
    pub disks: Vec<Disk>,
    pub ports: Vec<Port>,
    /// Each process's user and command line.
    pub commands: HashMap<u32, (String, String)>,
    page: u64,
    section: Section,
    now: Counters,
    before: Option<Counters>,
    sample: Sample,
    available: Option<u64>,
    free: u64,
    /// Each task's ticks, in the order of `sample.tasks`.
    ticks: Vec<u64>,
}

impl Reader {
    /// Take a line; the sample it completes, if it does.
    pub fn line(&mut self, line: &str) -> Option<Sample> {
        if let Some(mark) = line.strip_prefix('@') {
            let (name, rest) = mark.split_once(' ').unwrap_or((mark, ""));
            let section = match name {
                "host" => {
                    self.host.name = rest.to_string();
                    Section::None
                }
                "kernel" => {
                    self.host.kernel = rest.to_string();
                    Section::None
                }
                "os" => {
                    self.host.os = rest.to_string();
                    Section::None
                }
                "page" => {
                    self.page = rest.trim().parse().unwrap_or(4096);
                    Section::None
                }
                "now" => {
                    self.now = Counters::default();
                    self.sample = Sample::default();
                    self.available = None;
                    self.free = 0;
                    self.ticks.clear();
                    Section::Now
                }
                "load" => Section::Load,
                "mem" => Section::Mem,
                "net" => Section::Net,
                "io" => Section::Io,
                "tasks" => Section::Tasks,
                "disks" => {
                    self.disks.clear();
                    Section::Disks
                }
                "commands" => {
                    self.commands.clear();
                    Section::Commands
                }
                "ports" => {
                    self.ports.clear();
                    Section::Ports
                }
                "end" => {
                    self.section = Section::None;
                    return Some(self.finish());
                }
                _ => return None,
            };
            self.section = section;
            return None;
        }
        match self.section {
            Section::None => {}
            Section::Now => self.stat(line),
            Section::Load => {
                for (slot, text) in self.sample.load.iter_mut().zip(line.split(' ')) {
                    *slot = text.parse().unwrap_or(0.);
                }
            }
            Section::Mem => self.mem(line),
            Section::Net => self.net(line),
            Section::Io => self.io(line),
            Section::Tasks => self.task(line),
            Section::Disks => self.disks.extend(disk(line)),
            Section::Commands => {
                let mut rest = line;
                if let Some(pid) = word(&mut rest).and_then(|w| w.parse().ok())
                    && let Some(user) = word(&mut rest)
                {
                    self.commands
                        .insert(pid, (user.to_string(), rest.trim().to_string()));
                }
            }
            Section::Ports => {
                if let Some(port) = port(line)
                    && !self.ports.contains(&port)
                {
                    self.ports.push(port);
                }
            }
        }
        None
    }

    fn stat(&mut self, line: &str) {
        let mut words = line.split_whitespace();
        let first = words.next().unwrap_or("");
        if first == "cpu" {
            // user nice system idle iowait irq softirq steal (guest time is
            // in user already).
            let n: Vec<u64> = words.take(8).map(|w| w.parse().unwrap_or(0)).collect();
            self.now.total = n.iter().sum();
            let idle = n.get(3).unwrap_or(&0) + n.get(4).unwrap_or(&0);
            self.now.busy = self.now.total - idle;
        } else if first.starts_with("cpu") {
            self.sample.cores += 1;
        } else if let Ok(uptime) = first.parse() {
            self.now.uptime = uptime;
            self.sample.uptime = uptime;
        }
    }

    fn mem(&mut self, line: &str) {
        let Some((name, kb)) = line.split_once(' ') else {
            return;
        };
        let bytes = kb.trim().parse::<u64>().unwrap_or(0) * 1024;
        match name.trim_end_matches(':') {
            "MemTotal" => self.sample.mem_total = bytes,
            "MemAvailable" => self.available = Some(bytes),
            // (Old kernels don't say what is available.)
            "MemFree" | "Buffers" | "Cached" => self.free += bytes,
            "SwapTotal" => self.sample.swap_total = bytes,
            "SwapFree" => {
                self.sample.swap_used = self.sample.swap_total.saturating_sub(bytes);
            }
            _ => {}
        }
    }

    fn net(&mut self, line: &str) {
        let Some((name, numbers)) = line.split_once(':') else {
            return;
        };
        // What goes through a bridge or a container's end of a cable is
        // counted on the real interface already.
        const INNER: [&str; 6] = ["lo", "veth", "docker", "br-", "cni", "virbr"];
        let name = name.trim();
        if INNER.iter().any(|p| name.starts_with(p)) {
            return;
        }
        let n: Vec<u64> = numbers
            .split_whitespace()
            .map(|w| w.parse().unwrap_or(0))
            .collect();
        self.now.received += n.first().unwrap_or(&0);
        self.now.sent += n.get(8).unwrap_or(&0);
    }

    fn io(&mut self, line: &str) {
        let n: Vec<&str> = line.split_whitespace().collect();
        let sectors = |ix: usize| n.get(ix).and_then(|w| w.parse::<u64>().ok()).unwrap_or(0);
        if n.get(2).is_some_and(|name| whole_disk(name)) {
            self.now.read += sectors(5) * 512;
            self.now.written += sectors(9) * 512;
        }
    }

    fn task(&mut self, line: &str) {
        let mut words = line.splitn(4, ' ');
        let mut number = || words.next().and_then(|w| w.parse::<u64>().ok());
        let (Some(pid), Some(ticks), Some(pages)) = (number(), number(), number()) else {
            return;
        };
        let pid = pid as u32;
        self.now.ticks.insert(pid, ticks);
        self.ticks.push(ticks);
        self.sample.tasks.push(Task {
            pid,
            cpu: 0.,
            memory: pages * self.page,
            name: words.next().unwrap_or("").to_string(),
        });
    }

    fn finish(&mut self) -> Sample {
        let mut sample = std::mem::take(&mut self.sample);
        let now = std::mem::take(&mut self.now);
        let available = self.available.unwrap_or(self.free);
        sample.mem_used = sample.mem_total.saturating_sub(available);
        if let Some(before) = &self.before {
            let seconds = now.uptime - before.uptime;
            let total = now.total.saturating_sub(before.total);
            if seconds > 0. && total > 0 {
                let rate = |a: u64, b: u64| a.saturating_sub(b) as f64 / seconds;
                sample.received = rate(now.received, before.received);
                sample.sent = rate(now.sent, before.sent);
                sample.read = rate(now.read, before.read);
                sample.written = rate(now.written, before.written);
                let share = |ticks: u64| ticks as f32 / total as f32 * 100.;
                sample.cpu = Some(share(now.busy.saturating_sub(before.busy)).min(100.));
                for (task, ticks) in sample.tasks.iter_mut().zip(&self.ticks) {
                    // (A process seen for the first time has no rate yet.)
                    let was = before.ticks.get(&task.pid).unwrap_or(ticks);
                    task.cpu = share(ticks.saturating_sub(*was)) * sample.cores.max(1) as f32;
                }
            }
        }
        self.before = Some(now);
        sample
    }
}

/// Take the next word off the front of `rest`.
fn word<'a>(rest: &mut &'a str) -> Option<&'a str> {
    let text = rest.trim_start();
    let end = text.find(char::is_whitespace).unwrap_or(text.len());
    let (head, tail) = text.split_at(end);
    *rest = tail;
    (!head.is_empty()).then_some(head)
}

/// `sda`, `vdb`, `nvme0n1`, not their partitions or what is built on them.
fn whole_disk(name: &str) -> bool {
    let letters = |rest: &str| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_lowercase());
    for prefix in ["sd", "hd", "vd", "xvd"] {
        if let Some(rest) = name.strip_prefix(prefix) {
            return letters(rest);
        }
    }
    (name.starts_with("nvme") || name.starts_with("mmcblk")) && !name.contains('p')
}

/// A line of `df -Pk` that is a real disk.
fn disk(line: &str) -> Option<Disk> {
    let mut rest = line;
    let device = word(&mut rest)?;
    let total: u64 = word(&mut rest)?.parse().ok()?;
    let used: u64 = word(&mut rest)?.parse().ok()?;
    word(&mut rest)?; // available
    word(&mut rest)?; // percent
    let mount = rest.trim();
    let real = device.starts_with('/') || device == "overlay" && mount == "/";
    // (Snaps are read-only images, always full; containers get single files
    // of the host's disk mounted.)
    let noise = device.starts_with("/dev/loop")
        || mount.starts_with("/etc/")
        || mount.starts_with("/var/lib/docker/");
    (real && !noise && total > 0).then(|| Disk {
        mount: mount.to_string(),
        total: total * 1024,
        used: used * 1024,
    })
}

/// A line of `ss -tulnp` or `netstat -tulnp`.
fn port(line: &str) -> Option<Port> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let protocol = *words.first()?;
    if !protocol.starts_with("tcp") && !protocol.starts_with("udp") {
        return None;
    }
    // netstat has numbers where ss has the state.
    let netstat = words.get(1)?.parse::<u64>().is_ok();
    let (address, port) = words.get(if netstat { 3 } else { 4 })?.rsplit_once(':')?;
    let (process, pid) = if netstat {
        // `198/sshd: /usr/sbin`: the name may go on with a cut command line.
        let owner = words.iter().skip(5).find_map(|w| {
            let (pid, name) = w.split_once('/')?;
            Some((name.trim_end_matches(':').to_string(), pid.parse().ok()?))
        });
        match owner {
            Some((name, pid)) => (name, Some(pid)),
            None => (String::new(), None),
        }
    } else {
        // users:(("nginx",pid=1001,fd=6),("nginx",pid=1002,fd=6))
        let users = line.split_once("users:((").map_or("", |(_, u)| u);
        let name = users.split('"').nth(1).unwrap_or("").to_string();
        let pid = users
            .split_once("pid=")
            .and_then(|(_, p)| p.split(|c: char| !c.is_ascii_digit()).next())
            .and_then(|p| p.parse().ok());
        (name, pid)
    };
    Some(Port {
        protocol: protocol.trim_end_matches('6').to_string(),
        address: match address.split('%').next().unwrap_or(address) {
            "*" | "0.0.0.0" | "[::]" | "::" => "all addresses".to_string(),
            one => one.to_string(),
        },
        port: port.parse().ok()?,
        process,
        pid,
    })
}

/// `1.5 GB`.
pub fn bytes(n: f64) -> String {
    let mut n = n;
    for unit in ["B", "KB", "MB", "GB"] {
        // (Not "1024 MB" for what rounds up to a whole one.)
        if n < 1023.5 {
            return if unit == "B" || n >= 100. {
                format!("{n:.0} {unit}")
            } else {
                format!("{n:.1} {unit}")
            };
        }
        n /= 1024.;
    }
    format!("{n:.1} TB")
}

/// `12 days 3 h`, `3 h 20 min`, `20 min`.
pub fn uptime(seconds: f64) -> String {
    let minutes = (seconds / 60.) as u64;
    let (days, hours, minutes) = (minutes / 1440, minutes / 60 % 24, minutes % 60);
    match (days, hours) {
        (0, 0) => format!("{minutes} min"),
        (0, _) => format!("{hours} h {minutes} min"),
        (1, _) => format!("1 day {hours} h"),
        _ => format!("{days} days {hours} h"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn feed(reader: &mut Reader, text: &str) -> Option<Sample> {
        text.lines().filter_map(|l| reader.line(l)).last()
    }

    const FIRST: &str = "@host web-1\n@kernel Linux 6.1\n@os Debian GNU/Linux 12\n@page 4096
@now\n100.00 380.00\ncpu  100 0 100 800 0 0 0 0 0 0\ncpu0 50 0 50 400 0 0 0 0 0 0\ncpu1 50 0 50 400 0 0 0 0 0 0
@load\n0.50 0.25 0.10 1/200 4242
@mem\nMemTotal: 1000\nMemFree: 100\nMemAvailable: 600\nBuffers: 50\nCached: 400\nSwapTotal: 200\nSwapFree: 150
@net\nInter-|   Receive\n face |bytes\n    lo: 900 0 0 0 0 0 0 0 900 0\n  eth0: 1000 0 0 0 0 0 0 0 2000 0\n vethab: 7 0 0 0 0 0 0 0 7 0
@io\n 8 0 sda 1 0 10 0 1 0 20 0 0 0 0\n 8 1 sda1 1 0 10 0 1 0 20 0 0 0 0
@tasks\n1 10 100 systemd\n42 50 200 tmux: server (1)
@disks\nFilesystem 1024-blocks Used Available Capacity Mounted on\n/dev/sda1 1000 250 750 25% /mnt/my disk\ntmpfs 10 0 10 0% /run\n/dev/loop3 5 5 0 100% /snap/core
@commands\n  PID USER COMMAND\n    1 root /sbin/init splash\n   42 deploy tmux: server
@ports\nNetid State Recv-Q Send-Q Local Address:Port Peer Address:Port Process
tcp LISTEN 0 511 0.0.0.0:80 0.0.0.0:* users:((\"nginx\",pid=7,fd=6),(\"nginx\",pid=8,fd=6))
udp UNCONN 0 0 127.0.0.53%lo:53 0.0.0.0:*
@end\n";

    #[test]
    fn reads_a_sample_and_works_out_rates_from_the_next() {
        let mut r = Reader::default();
        let one = feed(&mut r, FIRST).unwrap();
        assert_eq!(r.host.name, "web-1");
        assert_eq!((one.cores, one.cpu, one.load), (2, None, [0.5, 0.25, 0.1]));
        assert_eq!(
            (one.mem_used, one.swap_used),
            ((1000 - 600) * 1024, 50 * 1024)
        );
        assert_eq!(one.tasks[1].name, "tmux: server (1)");
        assert_eq!(one.tasks[1].memory, 200 * 4096);
        assert_eq!(r.commands[&1].1, "/sbin/init splash");
        assert_eq!(r.disks.len(), 1);
        assert_eq!(r.disks[0].mount, "/mnt/my disk");
        assert_eq!((r.ports[0].port, r.ports[0].pid), (80, Some(7)));
        assert_eq!(r.ports[0].process, "nginx");
        assert_eq!(r.ports[1].address, "127.0.0.53");
        assert_eq!(r.ports[1].process, "");

        let two = feed(
            &mut r,
            "@now\n102.00 1\ncpu  150 0 150 900 0 0 0 0 0 0\ncpu0 1\ncpu1 1
@net\n  eth0: 3000 0 0 0 0 0 0 0 2000 0
@io\n 8 0 sda 1 0 14 0 1 0 20 0 0 0 0
@tasks\n42 100 200 tmux\n43 9 1 new\n@end",
        )
        .unwrap();
        // 100 of 200 ticks were busy; the task had 50 of them, on 2 cores.
        assert_eq!(two.cpu, Some(50.));
        assert_eq!(two.tasks[0].cpu, 50.);
        assert_eq!(two.tasks[1].cpu, 0.);
        assert_eq!((two.received, two.sent, two.read), (1000., 0., 1024.));
        // The slow sections stay from the last time they came.
        assert_eq!(r.disks.len(), 1);
    }

    #[test]
    fn reads_netstat_and_whole_disks() {
        let p = port("tcp6 0 0 :::8080 :::* LISTEN 99/java").unwrap();
        assert_eq!((p.protocol.as_str(), p.port), ("tcp", 8080));
        assert_eq!((p.address.as_str(), p.pid), ("all addresses", Some(99)));
        assert_eq!(
            port("tcp 0 0 1.2.3.4:22 0.0.0.0:* LISTEN -").unwrap().pid,
            None
        );
        let p = port("tcp 0 0 :::2222 :::* LISTEN 198/sshd: /usr/sbin/ssh").unwrap();
        assert_eq!((p.process.as_str(), p.pid), ("sshd", Some(198)));
        assert!(whole_disk("nvme0n1") && whole_disk("vda") && whole_disk("mmcblk0"));
        assert!(!whole_disk("nvme0n1p1") && !whole_disk("sda1") && !whole_disk("dm-0"));
    }

    #[test]
    fn says_sizes_and_times() {
        assert_eq!(bytes(512.), "512 B");
        assert_eq!(bytes(1024. * 1024. * 1024. - 9.), "1.0 GB");
        assert_eq!(bytes(1536.), "1.5 KB");
        assert_eq!(bytes(200. * 1024. * 1024.), "200 MB");
        assert_eq!(uptime(59. * 60.), "59 min");
        assert_eq!(uptime(86400. * 3. + 7200.), "3 days 2 h");
    }

    /// Against a real Linux server: set `THUMBI_TEST_SSH`,
    /// `THUMBI_TEST_SSH_KEY` and `THUMBI_TEST_SSH_USER`.
    #[test]
    fn watches_a_server_and_leaves_nothing_running() {
        use crate::ssh::exec::{Followed, follow, run};
        let var = |name: &str| std::env::var(format!("THUMBI_TEST_SSH{name}"));
        let (Ok(port), Ok(key), Ok(user)) = (var(""), var("_KEY"), var("_USER")) else {
            return;
        };
        let login = crate::ssh::Login {
            host: "127.0.0.1".into(),
            port: port.parse().unwrap(),
            user,
            key_path: Some(key),
            secret: None,
        };
        crate::db::runtime().block_on(async {
            let session = std::sync::Arc::new(crate::ssh::login(login, None).await.unwrap());
            let mut rx = follow(session.clone(), &script());
            let mut reader = Reader::default();
            let (mut samples, mut size) = (Vec::new(), 0);
            while samples.len() < 3 {
                let next = tokio::time::timeout(std::time::Duration::from_secs(15), rx.recv());
                match next.await.expect("a line in time") {
                    Some(Followed::Line(line)) => {
                        size += line.len() + 1;
                        samples.extend(reader.line(&line));
                    }
                    Some(Followed::Ended(why)) => panic!("ended: {why}"),
                    None => panic!("ended"),
                }
            }
            println!(
                "{size} bytes for 3 samples, {} tasks",
                samples[2].tasks.len()
            );
            let last = &samples[2];
            assert!(last.cpu.is_some() && last.cores > 0 && last.mem_used > 0);
            assert!(!last.tasks.is_empty() && !reader.commands.is_empty());
            assert!(!reader.disks.is_empty() && !reader.ports.is_empty());
            drop(rx);
            tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            // (`[@]` so that this command doesn't find itself.)
            let left = run(&session, "ps -ef 2>/dev/null | grep -c '[@]tasks' || true");
            assert_eq!(left.await.unwrap().trim(), "0", "the script still runs");
        });
    }
}
