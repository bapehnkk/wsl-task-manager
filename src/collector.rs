//! Data collection: one long-lived bash loop inside WSL streams snapshots over stdout,
//! a background thread parses them, groups processes and publishes a `Frame` for the UI.

use std::collections::{HashMap, VecDeque};
use std::io::{BufRead, BufReader, Write};
use std::os::windows::process::CommandExt;
use std::process::{ChildStdin, Command, Stdio};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use crate::json::Json;
use crate::win;

// Every wsl.exe call goes to the default distro, so nothing here is tied to one machine.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;
const SCRIPT_PATH: &str = "/tmp/wsl-task-manager.sh";
pub const HISTORY_LEN: usize = 120;

/// Runs inside WSL. A newline on stdin triggers an immediate snapshot; otherwise every 2 s.
const SCRIPT: &str = r#"
while :; do
  echo ===DISTRO; echo "$WSL_DISTRO_NAME"
  echo ===NPROC; nproc
  echo ===MEM; cat /proc/meminfo
  echo ===STAT; head -1 /proc/stat
  echo ===CPU
  cat /proc/[0-9]*/stat 2>/dev/null | awk -F') ' '{split($1,a," "); split($2,b," "); print a[1], b[12]+b[13]}'
  echo ===CWD
  ls -l /proc/[0-9]*/cwd 2>/dev/null
  echo ===PS
  ps -ww -eo pid=,ppid=,rss=,args=
  echo ===END
  if ! read -r -t 2 _; then
    [ $? -gt 128 ] || sleep 2
  fi
done
"#;

#[derive(Clone, Debug)]
pub struct ProcRow {
    pub pid: i32,
    pub mem_mb: f64,
    pub cpu: f64,
    pub args: String,
}

#[derive(Clone, Debug)]
pub struct Group {
    pub key: String,
    pub app: String,
    pub project: String,
    pub cwd: String,
    pub mem_mb: f64,
    pub cpu: f64,
    pub procs: Vec<ProcRow>,
    /// Set for Docker containers: they live in the docker-desktop distro, invisible to the default distro's ps.
    pub docker: Option<DockerInfo>,
}

#[derive(Clone, Debug)]
pub struct DockerInfo {
    pub id: String,
    pub image: String,
    pub status: String,
    pub ports: String,
    pub pids: u32,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MemInfo {
    pub total: f64,
    pub used: f64,
    pub cache: f64,
    pub free: f64,
}

#[derive(Clone, Debug, Default)]
pub struct Frame {
    pub groups: Vec<Group>,
    pub mem: MemInfo,
    pub cpu_total: f64,
    /// false on the very first sample: there is nothing to diff against yet
    pub cpu_valid: bool,
    pub ncpu: u32,
    /// Name of the default WSL distro, used for `\\wsl.localhost\<distro>` paths.
    pub distro: String,
    pub vmmem_mb: Option<f64>,
    pub host_mb: Option<(f64, f64)>,
    pub process_count: usize,
    pub time: String,
}

#[derive(Default)]
pub struct History {
    pub vmmem: VecDeque<f32>,
    pub cpu: VecDeque<f32>,
}

/// Collector problems; the UI turns them into text in the current language.
#[derive(Clone, Debug)]
pub enum CollectorError {
    Spawn(String),
    Reconnecting,
}

/// Something background work wants to tell the user once.
#[derive(Clone, Debug)]
pub enum Notice {
    AutoReclaimed { cache_mb: f64 },
}

pub struct Shared {
    pub frame: Option<Arc<Frame>>,
    pub error: Option<CollectorError>,
    pub history: History,
    /// Running Docker containers, refreshed by their own (slower) thread.
    pub docker: Arc<Vec<Group>>,
    /// Drop the Linux page cache on its own when it grows (WSL's gradual reclaim only works on an idle VM).
    pub auto_reclaim: bool,
    /// Auto-reclaim kicks in when the droppable cache is bigger than this.
    pub reclaim_threshold_mb: f64,
    pub last_reclaim: Option<Instant>,
    pub notice: Option<Notice>,
}

impl Default for Shared {
    fn default() -> Self {
        Self {
            frame: None,
            error: None,
            history: History::default(),
            docker: Arc::new(Vec::new()),
            auto_reclaim: true,
            reclaim_threshold_mb: 2048.0,
            last_reclaim: None,
            notice: None,
        }
    }
}

/// Auto-reclaim runs at most this often.
pub const AUTO_RECLAIM_EVERY: Duration = Duration::from_secs(5 * 60);

pub struct Collector {
    pub shared: Arc<Mutex<Shared>>,
    stdin: Arc<Mutex<Option<ChildStdin>>>,
}

impl Collector {
    pub fn start(ctx: eframe::egui::Context) -> Self {
        let shared = Arc::new(Mutex::new(Shared::default()));
        let stdin = Arc::new(Mutex::new(None));
        let (s, i, c) = (shared.clone(), stdin.clone(), ctx.clone());
        thread::Builder::new()
            .name("wsl-collector".into())
            .spawn(move || run(c, s, i))
            .expect("spawn collector thread");
        let s = shared.clone();
        thread::Builder::new()
            .name("docker-collector".into())
            .spawn(move || run_docker(ctx, s))
            .expect("spawn docker thread");
        Self { shared, stdin }
    }

    /// Ask the WSL loop for a snapshot right now.
    pub fn refresh_now(&self) {
        self.refresher().refresh_now();
    }

    /// A cheap handle that background threads can use to trigger a refresh.
    pub fn refresher(&self) -> Refresher {
        Refresher(self.stdin.clone())
    }
}

pub struct Refresher(Arc<Mutex<Option<ChildStdin>>>);

impl Refresher {
    pub fn refresh_now(&self) {
        if let Some(stdin) = self.0.lock().unwrap().as_mut() {
            let _ = stdin.write_all(b"\n");
            let _ = stdin.flush();
        }
    }
}

fn wsl_command() -> Command {
    let mut c = Command::new("wsl.exe");
    c.creation_flags(CREATE_NO_WINDOW);
    c
}

/// Fire-and-forget wsl.exe action (kill, drop caches...). Calls `done` when it finishes.
pub fn run_action(args: Vec<String>, done: impl FnOnce(bool) + Send + 'static) {
    run_program("wsl.exe", args, done);
}

/// Fire-and-forget docker.exe action (stop, restart).
pub fn run_docker_action(args: Vec<String>, done: impl FnOnce(bool) + Send + 'static) {
    run_program("docker.exe", args, done);
}

fn run_program(program: &'static str, args: Vec<String>, done: impl FnOnce(bool) + Send + 'static) {
    thread::spawn(move || {
        let ok = Command::new(program)
            .creation_flags(CREATE_NO_WINDOW)
            .args(&args)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .map(|s| s.success())
            .unwrap_or(false);
        done(ok);
    });
}

pub fn kill_args(pids: &[i32]) -> Vec<String> {
    let mut a: Vec<String> = ["-e", "kill", "-TERM"].iter().map(|s| s.to_string()).collect();
    a.extend(pids.iter().map(|p| p.to_string()));
    a
}

pub fn drop_cache_args() -> Vec<String> {
    ["-u", "root", "-e", "sh", "-c", "sync; echo 3 > /proc/sys/vm/drop_caches"]
        .iter()
        .map(|s| s.to_string())
        .collect()
}

pub fn shutdown_wsl() {
    let _ = wsl_command().arg("--shutdown").status();
}

fn base64(input: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b = [chunk[0], *chunk.get(1).unwrap_or(&0), *chunk.get(2).unwrap_or(&0)];
        let n = (b[0] as u32) << 16 | (b[1] as u32) << 8 | b[2] as u32;
        for i in 0..4 {
            if i <= chunk.len() {
                out.push(T[(n >> (18 - 6 * i) & 63) as usize] as char);
            } else {
                out.push('=');
            }
        }
    }
    out
}

fn run(ctx: eframe::egui::Context, shared: Arc<Mutex<Shared>>, stdin_slot: Arc<Mutex<Option<ChildStdin>>>) {
    let bootstrap = format!("echo {} | base64 -d > {SCRIPT_PATH} && exec bash {SCRIPT_PATH}", base64(SCRIPT.as_bytes()));
    let mut state = State::default();
    loop {
        let child = wsl_command()
            .args(["-e", "sh", "-c", &bootstrap])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match child {
            Ok(c) => c,
            Err(e) => {
                shared.lock().unwrap().error = Some(CollectorError::Spawn(e.to_string()));
                ctx.request_repaint();
                thread::sleep(Duration::from_secs(5));
                continue;
            }
        };
        *stdin_slot.lock().unwrap() = child.stdin.take();
        let mut reader = BufReader::new(child.stdout.take().expect("piped stdout"));
        let mut block = String::new();
        let mut line = Vec::new();
        loop {
            line.clear();
            match reader.read_until(b'\n', &mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            let text = String::from_utf8_lossy(&line);
            let text = text.trim_end_matches(['\r', '\n']);
            if text == "===END" {
                let frame = state.process(&block);
                let mut sh = shared.lock().unwrap();
                let due = sh.last_reclaim.is_none_or(|t| t.elapsed() >= AUTO_RECLAIM_EVERY);
                if sh.auto_reclaim && due && frame.mem.cache > sh.reclaim_threshold_mb {
                    sh.last_reclaim = Some(Instant::now());
                    let cache_mb = frame.mem.cache;
                    let (s2, c2) = (shared.clone(), ctx.clone());
                    run_action(drop_cache_args(), move |ok| {
                        if ok {
                            s2.lock().unwrap().notice = Some(Notice::AutoReclaimed { cache_mb });
                            c2.request_repaint();
                        }
                    });
                }
                push(&mut sh.history.vmmem, frame.vmmem_mb.unwrap_or(0.0) as f32);
                if frame.cpu_valid {
                    push(&mut sh.history.cpu, frame.cpu_total as f32);
                }
                sh.frame = Some(Arc::new(frame));
                sh.error = None;
                drop(sh);
                ctx.request_repaint();
                block.clear();
            } else {
                block.push_str(text);
                block.push('\n');
            }
        }
        *stdin_slot.lock().unwrap() = None;
        let _ = child.kill();
        let _ = child.wait();
        shared.lock().unwrap().error = Some(CollectorError::Reconnecting);
        ctx.request_repaint();
        thread::sleep(Duration::from_secs(3));
    }
}

fn push(q: &mut VecDeque<f32>, v: f32) {
    if q.len() == HISTORY_LEN {
        q.pop_front();
    }
    q.push_back(v);
}

#[derive(Default)]
struct State {
    prev_ticks: HashMap<i32, f64>,
    prev_time: Option<Instant>,
    prev_stat: Option<(f64, f64)>,
}

struct Proc {
    pid: i32,
    ppid: i32,
    rss_mb: f64,
    args: String,
    exe: String,
}

impl State {
    fn process(&mut self, text: &str) -> Frame {
        let mut sections: HashMap<&str, Vec<&str>> = HashMap::new();
        let mut cur = "";
        for line in text.lines() {
            if let Some(name) = line.strip_prefix("===") {
                cur = name;
                sections.entry(cur).or_default();
            } else if !cur.is_empty() {
                sections.entry(cur).or_default().push(line);
            }
        }
        let sec = |name: &str| sections.get(name).map(|v| v.as_slice()).unwrap_or(&[]);

        let ncpu = sec("NPROC").iter().find_map(|l| l.trim().parse::<u32>().ok()).unwrap_or(1).max(1);

        let mut meminfo: HashMap<&str, f64> = HashMap::new();
        for l in sec("MEM") {
            if let Some((k, v)) = l.split_once(':') {
                if let Some(n) = v.split_whitespace().next().and_then(|n| n.parse::<f64>().ok()) {
                    meminfo.insert(k.trim(), n / 1024.0);
                }
            }
        }
        let g = |k: &str| meminfo.get(k).copied().unwrap_or(0.0);
        let total = g("MemTotal");
        let free = g("MemFree");
        // Shmem (tmpfs, /dev/shm) sits inside "Cached" but can't be dropped, so it counts as used.
        let cache = (g("Buffers") + g("Cached") + g("SReclaimable") - g("Shmem")).max(0.0);
        let mem = MemInfo { total, free, cache, used: (total - free - cache).max(0.0) };

        // whole-VM CPU from /proc/stat
        let mut cpu_total = 0.0;
        let cpu_valid = self.prev_stat.is_some();
        if let Some(l) = sec("STAT").first() {
            let v: Vec<f64> = l.split_whitespace().skip(1).filter_map(|x| x.parse().ok()).collect();
            if v.len() >= 5 {
                let all: f64 = v.iter().take(8).sum();
                let idle = v[3] + v[4];
                if let Some((pall, pidle)) = self.prev_stat {
                    let (da, di) = (all - pall, idle - pidle);
                    if da > 0.0 {
                        cpu_total = ((da - di) / da * 100.0).clamp(0.0, 100.0);
                    }
                }
                self.prev_stat = Some((all, idle));
            }
        }

        let mut ticks: HashMap<i32, f64> = HashMap::new();
        for l in sec("CPU") {
            let mut it = l.split_whitespace();
            if let (Some(p), Some(t)) = (it.next(), it.next()) {
                if let (Ok(p), Ok(t)) = (p.parse(), t.parse()) {
                    ticks.insert(p, t);
                }
            }
        }

        let mut cwd: HashMap<i32, String> = HashMap::new();
        for l in sec("CWD") {
            // lrwxrwxrwx 1 user user 0 Nov 21 12:00 /proc/123/cwd -> /home/user/project
            if let Some((left, target)) = l.split_once(" -> ") {
                if let Some(pid) = left.rsplit("/proc/").next().and_then(|s| s.strip_suffix("/cwd")).and_then(|s| s.parse().ok()) {
                    cwd.insert(pid, target.to_string());
                }
            }
        }

        let mut procs: HashMap<i32, Proc> = HashMap::new();
        for l in sec("PS") {
            let mut fields = l.split_whitespace();
            let (Some(pid_s), Some(ppid_s), Some(rss_s)) = (fields.next(), fields.next(), fields.next()) else { continue };
            let (Ok(pid), Ok(ppid), Ok(rss)) = (pid_s.parse::<i32>(), ppid_s.parse::<i32>(), rss_s.parse::<f64>()) else { continue };
            let args = after_n_fields(l, 3).to_string();
            let first = args.split(' ').next().unwrap_or("");
            let exe = first.rsplit('/').next().unwrap_or(first).to_string();
            procs.insert(pid, Proc { pid, ppid, rss_mb: rss / 1024.0, args, exe });
        }

        // hide our own loop and whatever it spawned
        let ours: Vec<i32> = procs.values().filter(|p| p.args.contains("wsl-task-manager")).map(|p| p.pid).collect();
        let children: Vec<i32> = procs.values().filter(|p| ours.contains(&p.ppid)).map(|p| p.pid).collect();
        for pid in ours.iter().chain(children.iter()) {
            procs.remove(pid);
        }

        let now = Instant::now();
        let dt = self.prev_time.map(|t| now.duration_since(t).as_secs_f64()).unwrap_or(0.0);

        let mut groups: HashMap<String, Group> = HashMap::new();
        for p in procs.values() {
            let mut root = p;
            while let Some(parent) = procs.get(&root.ppid) {
                let same_chain = parent.exe == root.exe || (root.exe == "node" && parent.exe == "next-server");
                if !same_chain || parent.pid == root.pid {
                    break;
                }
                root = parent;
            }
            let app = label(root);
            let root_cwd = cwd.get(&root.pid).cloned().unwrap_or_default();
            let project = format_path(&root_cwd);
            let key = format!("{app}|{project}");
            let cpu = match (self.prev_ticks.get(&p.pid), ticks.get(&p.pid)) {
                (Some(a), Some(b)) if dt > 0.0 && b > a => (b - a) / (dt * 100.0 * ncpu as f64) * 100.0,
                _ => 0.0,
            };
            let g = groups.entry(key.clone()).or_insert_with(|| Group {
                key,
                app,
                project,
                cwd: root_cwd,
                mem_mb: 0.0,
                cpu: 0.0,
                procs: Vec::new(),
                docker: None,
            });
            g.mem_mb += p.rss_mb;
            g.cpu += cpu;
            g.procs.push(ProcRow { pid: p.pid, mem_mb: p.rss_mb, cpu, args: p.args.clone() });
        }
        let mut groups: Vec<Group> = groups.into_values().collect();
        for g in &mut groups {
            g.procs.sort_by(|a, b| b.mem_mb.total_cmp(&a.mem_mb));
        }

        self.prev_ticks = ticks;
        self.prev_time = Some(now);

        Frame {
            process_count: procs.len(),
            groups,
            mem,
            cpu_total,
            cpu_valid,
            ncpu,
            distro: sec("DISTRO").first().map(|s| s.trim().to_string()).unwrap_or_default(),
            vmmem_mb: win::vmmem_mb(),
            host_mb: win::host_memory_mb(),
            time: win::local_hms(),
        }
    }
}

/// The rest of the line after `n` whitespace-separated fields (ps pads columns with spaces).
fn after_n_fields(line: &str, n: usize) -> &str {
    let mut rest = line.trim_start();
    for _ in 0..n {
        match rest.find(char::is_whitespace) {
            Some(i) => rest = rest[i..].trim_start(),
            None => return "",
        }
    }
    rest
}

fn label(p: &Proc) -> String {
    let a = p.args.as_str();
    let e = p.exe.as_str();
    if a.contains(".claude/remote") {
        return "Claude Code".into();
    }
    if a.contains("serena") {
        return "Serena MCP".into();
    }
    if a.contains("playwright-mcp") {
        return "Playwright MCP".into();
    }
    if e.starts_with("chrome") {
        if let Some(dir) = a.split_whitespace().find_map(|t| t.strip_prefix("--user-data-dir=")) {
            if dir.contains("ms-playwright") {
                return "Chrome · Playwright".into();
            }
            return format!("Chrome · {}", dir.trim_end_matches('/').rsplit('/').next().unwrap_or(dir));
        }
        return "Chrome".into();
    }
    if e == "next-server" {
        return "Next.js dev server".into();
    }
    if e == "node" || e.starts_with("python") {
        if let Some(tok) = a.split_whitespace().skip(1).find(|t| !t.starts_with('-')) {
            let name = match tok.find("node_modules/.bin/") {
                Some(i) => &tok[i + "node_modules/.bin/".len()..],
                None => tok.rsplit('/').next().unwrap_or(tok),
            };
            return format!("{e} · {name}");
        }
    }
    e.to_string()
}

fn format_path(path: &str) -> String {
    if path.is_empty() {
        return String::new();
    }
    if let Some(rest) = path.strip_prefix("/mnt/") {
        let mut chars = rest.chars();
        if let Some(drive) = chars.next() {
            let tail = chars.as_str();
            if tail.is_empty() || tail.starts_with('/') {
                let tail = if tail.is_empty() { "\\".to_string() } else { tail.replace('/', "\\") };
                return format!("{}:{tail}", drive.to_ascii_uppercase());
            }
        }
    }
    let p = if path.starts_with("/home/") {
        let after = &path["/home/".len()..];
        match after.find('/') {
            Some(i) => format!("~{}", &after[i..]),
            None => "~".to_string(),
        }
    } else {
        path.to_string()
    };
    if p == "~" || p == "/" { String::new() } else { p }
}

// ---------------------------------------------------------------------------------------------
// Docker: talk to the engine over its named pipe (what docker.exe does), no process per poll.

const DOCKER_PIPE: &str = r"\\.\pipe\docker_engine";
const DOCKER_INTERVAL: Duration = Duration::from_secs(3);
const DOCKER_RETRY: Duration = Duration::from_secs(15);

fn run_docker(ctx: eframe::egui::Context, shared: Arc<Mutex<Shared>>) {
    let mut prev_cpu: HashMap<String, (f64, f64)> = HashMap::new();
    loop {
        let (groups, wait) = match docker_snapshot(&mut prev_cpu) {
            Some(g) => (g, DOCKER_INTERVAL),
            // Docker Desktop stopped or not installed: check again later, it's just a failed open()
            None => (Vec::new(), DOCKER_RETRY),
        };
        let changed = {
            let mut sh = shared.lock().unwrap();
            let changed = !(sh.docker.is_empty() && groups.is_empty());
            sh.docker = Arc::new(groups);
            changed
        };
        if changed {
            ctx.request_repaint();
        }
        thread::sleep(wait);
    }
}

/// One HTTP/1.0 GET over the engine pipe; the server closes the connection after the response.
fn docker_get(path: &str) -> Option<Json> {
    use std::io::Read;
    let mut pipe = std::fs::OpenOptions::new().read(true).write(true).open(DOCKER_PIPE).ok()?;
    pipe.write_all(format!("GET {path} HTTP/1.0\r\nHost: docker\r\n\r\n").as_bytes()).ok()?;
    let mut buf = Vec::new();
    pipe.read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    let (head, body) = text.split_once("\r\n\r\n")?;
    let status_ok = head.lines().next().is_some_and(|l| l.split_whitespace().nth(1) == Some("200"));
    if !status_ok {
        return None;
    }
    Json::parse(body.trim())
}

fn docker_snapshot(prev_cpu: &mut HashMap<String, (f64, f64)>) -> Option<Vec<Group>> {
    let list = docker_get("/containers/json")?;
    let mut groups = Vec::new();
    let mut seen = Vec::new();
    for c in list.arr() {
        let Some(id) = c.get("Id").str() else { continue };
        let short: String = id.chars().take(12).collect();
        let name = c.get("Names").arr().first().and_then(Json::str).unwrap_or(&short).trim_start_matches('/').to_string();
        let labels = c.get("Labels");
        let cwd = labels.get("com.docker.compose.project.working_dir").str().unwrap_or("").to_string();
        let project = if !cwd.is_empty() {
            format_path(&cwd)
        } else {
            labels.get("com.docker.compose.project").str().unwrap_or("").to_string()
        };

        let mut ports: Vec<String> = Vec::new();
        for p in c.get("Ports").arr() {
            let private = p.get("PrivatePort").num().unwrap_or(0.0) as u32;
            let kind = p.get("Type").str().unwrap_or("tcp");
            let s = match p.get("PublicPort").num() {
                Some(public) => format!("{}→{private}/{kind}", public as u32),
                None => format!("{private}/{kind}"),
            };
            if !ports.contains(&s) {
                ports.push(s);
            }
        }

        let (mut mem_mb, mut cpu, mut pids) = (0.0, 0.0, 0);
        if let Some(st) = docker_get(&format!("/containers/{id}/stats?stream=false&one-shot=true")) {
            // same formula as `docker stats`: usage minus reclaimable page cache
            let usage = st.at(&["memory_stats", "usage"]).num().unwrap_or(0.0);
            let inactive = st
                .at(&["memory_stats", "stats", "inactive_file"])
                .num()
                .or_else(|| st.at(&["memory_stats", "stats", "total_inactive_file"]).num())
                .unwrap_or(0.0);
            mem_mb = (usage - inactive).max(0.0) / (1024.0 * 1024.0);
            pids = st.at(&["pids_stats", "current"]).num().unwrap_or(0.0) as u32;
            let total = st.at(&["cpu_stats", "cpu_usage", "total_usage"]).num().unwrap_or(0.0);
            let system = st.at(&["cpu_stats", "system_cpu_usage"]).num().unwrap_or(0.0);
            if let Some((pt, ps)) = prev_cpu.get(id) {
                let (dt, ds) = (total - pt, system - ps);
                if ds > 0.0 && dt >= 0.0 {
                    // system_cpu_usage sums all cores, so this is already a share of the whole VM
                    cpu = dt / ds * 100.0;
                }
            }
            prev_cpu.insert(id.to_string(), (total, system));
        }
        seen.push(id.to_string());

        groups.push(Group {
            key: format!("docker|{short}"),
            app: name,
            project,
            cwd,
            mem_mb,
            cpu,
            procs: Vec::new(),
            docker: Some(DockerInfo {
                id: short,
                image: c.get("Image").str().unwrap_or("").to_string(),
                status: c.get("Status").str().unwrap_or("").to_string(),
                ports: ports.join(", "),
                pids,
            }),
        });
    }
    prev_cpu.retain(|k, _| seen.contains(k));
    Some(groups)
}

/// Explorer-friendly location of a Linux (or already Windows) path.
pub fn explorer_path(path: &str, distro: &str) -> Option<String> {
    if path.is_empty() {
        return None;
    }
    if path.as_bytes().get(1) == Some(&b':') {
        return Some(path.to_string());
    }
    if let Some(rest) = path.strip_prefix("/mnt/") {
        let mut chars = rest.chars();
        if let Some(drive) = chars.next() {
            let tail = chars.as_str();
            if tail.is_empty() || tail.starts_with('/') {
                return Some(format!("{}:\\{}", drive.to_ascii_uppercase(), tail.trim_start_matches('/').replace('/', "\\")));
            }
        }
    }
    if distro.is_empty() {
        return None;
    }
    Some(format!("\\\\wsl.localhost\\{distro}{}", path.replace('/', "\\")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn base64_matches_reference() {
        assert_eq!(base64(b""), "");
        assert_eq!(base64(b"f"), "Zg==");
        assert_eq!(base64(b"fo"), "Zm8=");
        assert_eq!(base64(b"foo"), "Zm9v");
        assert_eq!(base64(b"foobar"), "Zm9vYmFy");
    }

    #[test]
    fn paths_are_humanized() {
        assert_eq!(format_path("/home/user/project"), "~/project");
        assert_eq!(format_path("/home/user"), "");
        assert_eq!(format_path("/mnt/c/WINDOWS/system32"), "C:\\WINDOWS\\system32");
        assert_eq!(format_path("/"), "");
        assert_eq!(explorer_path("/home/u/x", "Ubuntu").as_deref(), Some("\\\\wsl.localhost\\Ubuntu\\home\\u\\x"));
        assert_eq!(explorer_path("/mnt/d/games", "Ubuntu").as_deref(), Some("D:\\games"));
    }

    #[test]
    fn windows_paths_pass_through() {
        assert_eq!(explorer_path("C:\\Users\\x", "").as_deref(), Some("C:\\Users\\x"));
    }

    #[test]
    fn ps_args_survive_padding() {
        assert_eq!(after_n_fields("  13667     1 1550284 next-server (v16.4.3)", 3), "next-server (v16.4.3)");
    }
}
