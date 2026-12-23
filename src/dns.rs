//! A loopback-only forwarding resolver. Every request takes one immutable
//! snapshot, so a profile switch cannot mix a rule set and another upstream.
use crate::{Profile, rules::RuleIndex};
use anyhow::{Result, ensure};
use hickory_proto::{
    op::{Message, MessageType, OpCode, ResponseCode},
    rr::{
        DNSClass, RData, Record, RecordType,
        rdata::{A, AAAA},
    },
};
use serde::{Deserialize, Serialize};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

const WORKERS: usize = 16;
const POLL: Duration = Duration::from_millis(40);
const ATTEMPT: Duration = Duration::from_millis(900);
const MAX_FRAME: usize = u16::MAX as usize;

const LOG_CAPACITY: usize = 500;

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct QueryLog {
    pub timestamp_ms: u64,
    pub domain: String,
    pub qtype: String,
    pub profile: String,
    pub source: String,
    pub result: String,
    pub elapsed_ms: u64,
    #[serde(default)]
    pub elapsed_us: u64,
    #[serde(default)]
    pub transport: String,
    #[serde(default)]
    pub attempts: Vec<UpstreamAttempt>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UpstreamAttempt {
    pub address: SocketAddr,
    pub elapsed_us: u64,
    pub transport: String,
    pub outcome: String,
}

// Reserve space for the original question, profile and answer within the
// 8 MiB IPC limit for 500 rows. Keep the first failures and the final outcome.
const MAX_ATTEMPTS: usize = 48;

#[derive(Default)]
struct Trace {
    attempts: Vec<UpstreamAttempt>,
    omitted: usize,
}

impl Trace {
    fn record(&mut self, attempt: UpstreamAttempt) {
        if self.attempts.len() == MAX_ATTEMPTS {
            self.attempts.pop();
            self.omitted += 1;
        }
        self.attempts.push(attempt);
    }
}

#[derive(Default)]
struct Buffer {
    enabled: bool,
    generation: u64,
    queries: u64,
    rx_bytes: u64,
    tx_bytes: u64,
    rows: VecDeque<QueryLog>,
}

impl Buffer {
    fn clear(&mut self) {
        // In-flight queries must not repopulate a cleared or re-enabled log.
        self.generation = self.generation.wrapping_add(1);
        self.rows.clear();
    }
}

/// Shared by all workers. Entries are never written to the recovery journal.
#[derive(Clone, Default)]
pub struct QueryLogs(Arc<Mutex<Buffer>>);

impl QueryLogs {
    pub fn set_enabled(&self, enabled: bool) {
        let mut buffer = self.0.lock().unwrap();
        buffer.enabled = enabled;
        if !enabled {
            buffer.clear();
        }
    }

    pub fn clear(&self) {
        self.0.lock().unwrap().clear();
    }

    pub fn list(&self) -> Vec<QueryLog> {
        self.0.lock().unwrap().rows.iter().cloned().collect()
    }

    /// Client DNS payloads only. TCP framing, upstream traffic and activation probes
    /// are excluded. Clearing or disabling the log does not reset these totals.
    pub fn counters(&self) -> (u64, u64, u64) {
        let buffer = self.0.lock().unwrap();
        (buffer.queries, buffer.rx_bytes, buffer.tx_bytes)
    }

    fn begin(&self, rx: usize) -> Option<u64> {
        let mut buffer = self.0.lock().unwrap();
        buffer.queries += 1;
        buffer.rx_bytes += rx as u64;
        buffer.enabled.then_some(buffer.generation)
    }

    fn sent(&self, tx: usize) {
        self.0.lock().unwrap().tx_bytes += tx as u64;
    }

    fn push(&self, generation: u64, row: QueryLog) {
        let mut buffer = self.0.lock().unwrap();
        if buffer.enabled && buffer.generation == generation {
            if buffer.rows.len() == LOG_CAPACITY {
                buffer.rows.pop_back();
            }
            buffer.rows.push_front(row);
        }
    }
}

fn is_probe(domain: &str) -> bool {
    // Match only the exact random label generated during service activation.
    if domain.len() != 24 {
        return false;
    }
    let lower = domain.to_ascii_lowercase();
    lower
        .strip_prefix("hm-")
        .and_then(|s| s.strip_suffix(".test"))
        .is_some_and(|s| s.len() == 16 && s.bytes().all(|b| b.is_ascii_hexdigit()))
}

enum Source {
    Local,
    Upstream {
        addr: SocketAddr,
        routed: bool,
        error: Option<anyhow::Error>,
    },
    NoUpstream,
    Unsupported,
}

fn summarize(reply: &Message, source: Source) -> (String, String) {
    let mut result = format!("{:?}", reply.response_code()).to_ascii_uppercase();
    let origin = match source {
        Source::Local => "本地规则".to_owned(),
        Source::Upstream {
            addr,
            routed,
            error,
        } => {
            if let Some(error) = error {
                result.push_str(" · ");
                result.push_str(&failure(&error));
            }
            if routed {
                format!("分流 · {addr}")
            } else {
                addr.to_string()
            }
        }
        Source::NoUpstream => "未配置上游".to_owned(),
        Source::Unsupported => "不支持的请求".to_owned(),
    };
    if reply.truncated() {
        result.push_str(" · 已截断");
    } else if reply.response_code() == ResponseCode::NoError {
        if reply.answers().is_empty() {
            result.push_str(" · NODATA");
        } else {
            // Avoid logging TXT payloads, cookies, or unbounded answer sets.
            let ips: Vec<_> = reply
                .answers()
                .iter()
                .map(Record::data)
                .filter(|data| matches!(data, RData::A(_) | RData::AAAA(_)))
                .take(8)
                .map(ToString::to_string)
                .collect();
            if ips.is_empty() {
                result.push_str(&format!(" · {} 条记录", reply.answers().len()));
            } else {
                result.push_str(" · ");
                result.push_str(&ips.join(", "));
            }
        }
    }
    (origin, result)
}

struct Snapshot {
    profile: String,
    index: RuleIndex,
    upstreams: Vec<SocketAddr>,
}

impl Snapshot {
    fn new(addrs: &[SocketAddr], profile: &Profile, upstreams: Vec<SocketAddr>) -> Result<Self> {
        let routes = profile
            .rules
            .iter()
            .filter(|rule| rule.enabled)
            .flat_map(|rule| match &rule.target {
                crate::Target::Dns(pool) => pool.as_slice(),
                crate::Target::Ip(_) => &[],
            });
        for addr in upstreams.iter().chain(routes) {
            let ip = addr.ip().to_canonical();
            ensure!(
                addr.port() != 0 && !ip.is_unspecified() && !ip.is_multicast(),
                "无效上游 {addr}"
            );
            ensure!(
                !(ip.is_loopback() && addrs.iter().any(|a| a.port() == addr.port())),
                "上游 {addr} 可能造成 DNS 回环"
            );
        }
        Ok(Self {
            profile: profile.name.chars().take(256).collect(),
            index: RuleIndex::new(profile),
            upstreams,
        })
    }

    fn answer(&self, raw: &[u8], tcp: bool, logs: &QueryLogs) -> Result<(Vec<u8>, bool)> {
        let started = Instant::now();
        let request = Message::from_vec(raw)?;
        ensure!(
            request.message_type() == MessageType::Query,
            "expected query"
        );
        let [query] = request.queries() else {
            let reply = Message::error_msg(request.id(), request.op_code(), ResponseCode::FormErr);
            return Ok((reply.to_vec()?, false));
        };
        let name = query.name().to_ascii();
        let domain = name
            .strip_suffix('.')
            .filter(|d| !d.is_empty())
            .unwrap_or(&name);
        let counted = !is_probe(domain);
        let generation = if counted { logs.begin(raw.len()) } else { None };
        let mut trace = generation.map(|_| Trace::default());
        let (bytes, reply, source) = self.resolve(raw, tcp, &request, domain, trace.as_mut())?;
        if let (Some(generation), Some(trace)) = (generation, trace) {
            let elapsed = started.elapsed();
            let (source, mut result) = summarize(&reply, source);
            if trace.omitted > 0 {
                result.push_str(&format!(" · 省略 {} 条中间尝试", trace.omitted));
            }
            logs.push(
                generation,
                QueryLog {
                    timestamp_ms: SystemTime::now()
                        .duration_since(UNIX_EPOCH)
                        .unwrap_or_default()
                        .as_millis() as u64,
                    domain: domain.to_owned(),
                    qtype: query.query_type().to_string(),
                    profile: self.profile.clone(),
                    source,
                    result,
                    elapsed_ms: elapsed.as_millis() as u64,
                    elapsed_us: elapsed.as_micros() as u64,
                    transport: if tcp { "TCP" } else { "UDP" }.to_owned(),
                    attempts: trace.attempts,
                },
            );
        }
        Ok((bytes, counted))
    }

    fn resolve(
        &self,
        raw: &[u8],
        tcp: bool,
        request: &Message,
        domain: &str,
        mut trace: Option<&mut Trace>,
    ) -> Result<(Vec<u8>, Message, Source)> {
        let mut reply = Message::error_msg(request.id(), request.op_code(), ResponseCode::NoError);
        reply
            .set_recursion_available(true)
            .set_recursion_desired(request.recursion_desired());
        let query = &request.queries()[0];
        reply.add_query(query.clone());
        if request.op_code() != OpCode::Query || query.query_class() != DNSClass::IN {
            reply.set_response_code(ResponseCode::NotImp);
            return Ok((reply.to_vec()?, reply, Source::Unsupported));
        }
        let limit = if tcp {
            MAX_FRAME
        } else {
            usize::from(request.max_payload()).clamp(512, 1232)
        };
        let ips = self.index.lookup(domain);
        let mut source = Source::Local;
        if ips.is_empty() {
            source = Source::NoUpstream;
            // Select one pool before retrying. A failed private route must
            // never leak the query to the profile or global resolver.
            let route = self.index.route(domain);
            let routed = !route.is_empty();
            let pool = if routed { route } else { &self.upstreams };
            // Preserve the original wire representation, including EDNS options.
            let deadline = Instant::now() + Duration::from_secs(3);
            for &upstream in pool {
                if Instant::now() >= deadline {
                    break;
                }
                let end = deadline.min(Instant::now() + ATTEMPT);
                let origin = |error| Source::Upstream {
                    addr: upstream,
                    routed,
                    error,
                };
                match forward(upstream, raw, request, tcp, end, trace.as_deref_mut()) {
                    Ok((bytes, answer)) => {
                        if bytes.len() <= limit {
                            return Ok((bytes, answer, origin(None)));
                        }
                        let truncated = reply.truncate();
                        return Ok((truncated.to_vec()?, truncated, origin(None)));
                    }
                    Err(error) => source = origin(Some(error)),
                }
            }
            reply.set_response_code(ResponseCode::ServFail);
        } else {
            // A covered name owns every query type. Missing families get
            // NODATA rather than leaking this name to an upstream.
            for ip in ips {
                let data = match (query.query_type(), ip) {
                    (RecordType::A | RecordType::ANY, IpAddr::V4(v)) => RData::A(A(v)),
                    (RecordType::AAAA | RecordType::ANY, IpAddr::V6(v)) => RData::AAAA(AAAA(v)),
                    _ => continue,
                };
                reply.add_answer(Record::from_rdata(query.name().clone(), 5, data));
            }
        }
        let bytes = reply.to_vec()?;
        if bytes.len() > limit {
            let truncated = reply.truncate();
            return Ok((truncated.to_vec()?, truncated, source));
        }
        Ok((bytes, reply, source))
    }
}

fn remaining(end: Instant) -> io::Result<Duration> {
    end.checked_duration_since(Instant::now())
        .filter(|v| !v.is_zero())
        .ok_or_else(|| io::ErrorKind::TimedOut.into())
}

fn read_exact(stream: &mut TcpStream, mut buf: &mut [u8], end: Instant) -> io::Result<()> {
    while !buf.is_empty() {
        stream.set_read_timeout(Some(remaining(end)?))?;
        let n = stream.read(buf)?;
        if n == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        buf = &mut buf[n..];
    }
    Ok(())
}

fn read_frame(stream: &mut TcpStream, end: Instant) -> io::Result<Vec<u8>> {
    let mut len = [0; 2];
    read_exact(stream, &mut len, end)?;
    let mut bytes = vec![0; u16::from_be_bytes(len) as usize];
    read_exact(stream, &mut bytes, end)?;
    Ok(bytes)
}

fn write_frame(stream: &mut TcpStream, bytes: &[u8], end: Instant) -> io::Result<()> {
    stream.set_write_timeout(Some(remaining(end)?))?;
    stream.write_all(&(bytes.len() as u16).to_be_bytes())?;
    stream.write_all(bytes)
}

fn failure(error: &anyhow::Error) -> String {
    // Blocking sockets report a timeout as WouldBlock on Unix and TimedOut
    // on Windows. Do not include raw socket errors or wire data in the trace.
    if let Some(e) = error.downcast_ref::<io::Error>() {
        use io::ErrorKind::*;
        match e.kind() {
            TimedOut | WouldBlock => "上游请求超时".into(),
            ConnectionRefused => "连接被拒绝".into(),
            ConnectionReset => "连接被重置".into(),
            UnexpectedEof => "TCP 响应不完整".into(),
            NetworkUnreachable | HostUnreachable => "上游网络不可达".into(),
            kind => format!("网络错误 · {kind:?}"),
        }
    } else {
        error.to_string()
    }
}

fn exchange(
    addr: SocketAddr,
    raw: &[u8],
    request: &Message,
    tcp: bool,
    end: Instant,
) -> Result<(Vec<u8>, Message)> {
    let bytes = if tcp {
        let mut stream = TcpStream::connect_timeout(&addr, remaining(end)?)?;
        write_frame(&mut stream, raw, end)?;
        read_frame(&mut stream, end)?
    } else {
        let socket = UdpSocket::bind(if addr.is_ipv4() {
            "0.0.0.0:0"
        } else {
            "[::]:0"
        })?;
        socket.connect(addr)?;
        socket.set_write_timeout(Some(remaining(end)?))?;
        socket.send(raw)?;
        let mut buf = vec![0; MAX_FRAME];
        socket.set_read_timeout(Some(remaining(end)?))?;
        let n = socket.recv(&mut buf)?;
        buf.truncate(n);
        buf
    };
    let reply = Message::from_vec(&bytes).map_err(|_| anyhow::anyhow!("无法解析上游 DNS 响应"))?;
    ensure!(reply.id() == request.id(), "响应 ID 不匹配");
    ensure!(
        reply.message_type() == MessageType::Response
            && reply.op_code() == request.op_code()
            && reply.queries() == request.queries(),
        "DNS 响应与请求不匹配"
    );
    ensure!(
        reply.response_code() != ResponseCode::ServFail,
        "上游返回 SERVFAIL"
    );
    ensure!(!tcp || !reply.truncated(), "TCP 响应仍被截断");
    Ok((bytes, reply))
}

fn forward(
    addr: SocketAddr,
    raw: &[u8],
    request: &Message,
    mut tcp: bool,
    end: Instant,
    mut trace: Option<&mut Trace>,
) -> Result<(Vec<u8>, Message)> {
    loop {
        let started = trace.as_ref().map(|_| Instant::now());
        let result = exchange(addr, raw, request, tcp, end);
        if let (Some(log), Some(started)) = (trace.as_deref_mut(), started) {
            let elapsed_us = started.elapsed().as_micros() as u64;
            let outcome = match &result {
                Err(error) => failure(error),
                Ok((_, reply)) if reply.truncated() => "UDP 响应截断，回退 TCP".to_owned(),
                Ok((_, reply))
                    if reply.response_code() == ResponseCode::NoError
                        && reply.answers().is_empty() =>
                {
                    "NOERROR · NODATA".into()
                }
                Ok((_, reply)) => format!("{:?}", reply.response_code()).to_ascii_uppercase(),
            };
            log.record(UpstreamAttempt {
                address: addr,
                elapsed_us,
                transport: if tcp { "TCP" } else { "UDP" }.into(),
                outcome,
            });
        }
        let (bytes, reply) = result?;
        if !reply.truncated() {
            return Ok((bytes, reply));
        }
        // Only a UDP result can be truncated here. Reuse the same deadline.
        tcp = true;
    }
}

/// Detect synthetic DNS answers without using the system resolver, user rules
/// or query logs. A fixed sinkhole or an ambiguous response is insufficient.
#[cfg(any(windows, test))]
pub(crate) fn probe_fake_ip(addr: SocketAddr) -> bool {
    use hickory_proto::{op::Query, rr::Name};
    let ip = addr.ip().to_canonical();
    if addr.port() == 0
        || ip.is_unspecified()
        || ip.is_multicast()
        || ip == std::net::Ipv4Addr::BROADCAST
    {
        return false;
    }
    let deadline = Instant::now() + ATTEMPT;
    let probe = |nonce: u64| {
        let name = Name::from_ascii(format!("hm-{nonce:016x}.test.")).ok()?;
        let mut q = Message::new();
        q.set_id(rand::random())
            .set_recursion_desired(true)
            .add_query(Query::query(name.clone(), RecordType::A));
        let end = deadline.min(Instant::now() + ATTEMPT / 2);
        let (_, reply) = forward(addr, &q.to_vec().ok()?, &q, false, end, None).ok()?;
        let [answer] = reply.answers() else {
            return None;
        };
        if reply.response_code() != ResponseCode::NoError
            || answer.name() != &name
            || answer.dns_class() != DNSClass::IN
        {
            return None;
        }
        match answer.data() {
            RData::A(A(ip)) if matches!(ip.octets(), [198, 18 | 19, _, _]) => Some(*ip),
            _ => None,
        }
    };
    let [a, b] = rand::random::<[u64; 2]>();
    let second = if b == a { b ^ 1 } else { b };
    matches!((probe(a),probe(second)), (Some(x),Some(y)) if x != y)
}

// Probe the root NS set, so no user domain is sent during activation.
pub(crate) fn check_upstream(pool: &[SocketAddr]) -> Result<()> {
    use hickory_proto::{op::Query, rr::Name};
    let mut q = Message::new();
    q.set_id(rand::random())
        .set_recursion_desired(true)
        .add_query(Query::query(Name::root(), RecordType::NS));
    let wire = q.to_vec()?;
    let end = Instant::now() + Duration::from_secs(4);
    for addr in pool {
        if let Ok((_, reply)) = forward(
            *addr,
            &wire,
            &q,
            false,
            end.min(Instant::now() + ATTEMPT),
            None,
        ) && reply.response_code() == ResponseCode::NoError
        {
            return Ok(());
        }
        if Instant::now() >= end {
            break;
        }
    }
    anyhow::bail!("上游 DNS 未通过根域 NS 查询，请检查地址或网络")
}

enum Job {
    Udp(Arc<UdpSocket>, SocketAddr, Vec<u8>),
    Tcp(TcpStream),
}

impl Job {
    fn run(self, snapshot: &Snapshot, logs: &QueryLogs) -> Result<()> {
        match self {
            Self::Udp(socket, addr, bytes) => {
                let (reply, counted) = snapshot.answer(&bytes, false, logs)?;
                let written = socket.send_to(&reply, addr)?;
                if counted {
                    logs.sent(written);
                }
            }
            Self::Tcp(mut stream) => {
                // Accepted sockets can inherit nonblocking mode on Windows.
                stream.set_nonblocking(false)?;
                let bytes = read_frame(&mut stream, Instant::now() + ATTEMPT)?;
                let (reply, counted) = snapshot.answer(&bytes, true, logs)?;
                write_frame(&mut stream, &reply, Instant::now() + ATTEMPT)?;
                if counted {
                    logs.sent(reply.len());
                }
            }
        }
        Ok(())
    }
}

fn bind_pair(addr: SocketAddr) -> io::Result<(UdpSocket, TcpListener)> {
    for attempt in 0..32 {
        // Adjacent ports can all be excluded by Hyper-V. Draw a fresh
        // candidate on each retry and retain both sockets once bound.
        let mut candidate = addr;
        if addr.port() == 0 && attempt > 0 {
            use rand::Rng;
            candidate.set_port(rand::thread_rng().gen_range(20000..60000));
        }
        let pair = TcpListener::bind(candidate)
            .and_then(|tcp| UdpSocket::bind(tcp.local_addr()?).map(|udp| (udp, tcp)));
        match pair {
            Err(_) if addr.port() == 0 && attempt < 31 => continue,
            result => return result,
        }
    }
    unreachable!()
}

pub struct Server {
    addrs: Vec<SocketAddr>,
    snapshot: Arc<RwLock<Arc<Snapshot>>>,
    stop: Arc<AtomicBool>,
    threads: Vec<JoinHandle<()>>,
}

impl Server {
    pub fn start(
        addrs: &[SocketAddr],
        profile: Profile,
        upstreams: Vec<SocketAddr>,
    ) -> Result<Self> {
        Self::start_with_logs(addrs, profile, upstreams, QueryLogs::default())
    }

    pub fn start_with_logs(
        addrs: &[SocketAddr],
        profile: Profile,
        upstreams: Vec<SocketAddr>,
        logs: QueryLogs,
    ) -> Result<Self> {
        ensure!(!addrs.is_empty(), "缺少 DNS 监听地址");
        let mut sockets = Vec::new();
        let mut bound = Vec::new();
        for &addr in addrs {
            ensure!(addr.ip().is_loopback(), "仅允许在本机回环地址监听");
            let (udp, tcp) = bind_pair(addr)?;
            udp.set_read_timeout(Some(POLL))?;
            udp.set_write_timeout(Some(POLL))?;
            let addr = udp.local_addr()?;

            tcp.set_nonblocking(true)?;
            bound.push(addr);
            sockets.push((Arc::new(udp), tcp));
        }
        let snapshot = Arc::new(RwLock::new(Arc::new(Snapshot::new(
            &bound, &profile, upstreams,
        )?)));
        let mut server = Self {
            addrs: bound,
            snapshot,
            stop: Arc::new(AtomicBool::new(false)),
            threads: Vec::new(),
        };
        let (tx, rx) = mpsc::sync_channel::<Job>(WORKERS * 2);
        let rx = Arc::new(Mutex::new(rx));
        for _ in 0..WORKERS {
            let logs = logs.clone();
            let (rx, stop, state) = (rx.clone(), server.stop.clone(), server.snapshot.clone());
            server.threads.push(thread::Builder::new().spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let job = rx.lock().unwrap().recv_timeout(POLL);
                    let Ok(job) = job else { continue };
                    let snapshot = state.read().unwrap().clone();
                    let _ = job.run(&snapshot, &logs);
                }
            })?);
        }
        for (udp, tcp) in sockets {
            let (sender, stop) = (tx.clone(), server.stop.clone());
            server
                .threads
                .push(thread::Builder::new().spawn(move || receive_udp(udp, sender, stop))?);
            let (sender, stop) = (tx.clone(), server.stop.clone());
            server.threads.push(thread::Builder::new().spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    match tcp.accept() {
                        Ok((stream, addr)) if addr.ip().is_loopback() => {
                            let _ = sender.try_send(Job::Tcp(stream));
                        }
                        Ok(_) => {}
                        Err(_) => thread::sleep(POLL),
                    }
                }
            })?);
        }
        Ok(server)
    }

    pub fn addrs(&self) -> &[SocketAddr] {
        &self.addrs
    }

    pub fn update(&self, profile: Profile, upstreams: Vec<SocketAddr>) -> Result<()> {
        let snapshot = Snapshot::new(&self.addrs, &profile, upstreams)?;
        *self.snapshot.write().unwrap() = Arc::new(snapshot);
        Ok(())
    }
}

fn receive_udp(socket: Arc<UdpSocket>, sender: SyncSender<Job>, stop: Arc<AtomicBool>) {
    let mut buf = vec![0; MAX_FRAME];
    while !stop.load(Ordering::Relaxed) {
        match socket.recv_from(&mut buf) {
            Ok((n, addr)) if addr.ip().is_loopback() => {
                let _ = sender.try_send(Job::Udp(socket.clone(), addr, buf[..n].to_vec()));
            }
            Ok(_) => {}
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock
                ) => {}
            Err(_) => thread::sleep(POLL),
        }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hickory_proto::{op::Query, rr::Name};

    fn profile(text: &str) -> Profile {
        Profile {
            name: "test".into(),
            rules: crate::rules::parse(text).rules,
            upstreams: vec![],
        }
    }

    fn query(kind: RecordType) -> Message {
        let mut request = Message::new();
        request
            .set_id(0x1234)
            .set_recursion_desired(true)
            .add_query(Query::query(
                Name::from_ascii("one.dev.test.").unwrap(),
                kind,
            ));
        request
    }

    fn ask(addr: SocketAddr, kind: RecordType, tcp: bool) -> Message {
        let raw = query(kind).to_vec().unwrap();
        let timeout = Duration::from_secs(3);
        let bytes = if tcp {
            let mut stream = TcpStream::connect_timeout(&addr, timeout).unwrap();
            let end = Instant::now() + timeout;
            write_frame(&mut stream, &raw, end).unwrap();
            read_frame(&mut stream, end).unwrap()
        } else {
            let socket = UdpSocket::bind("127.0.0.1:0").unwrap();
            socket.set_read_timeout(Some(timeout)).unwrap();
            socket.send_to(&raw, addr).unwrap();
            let mut bytes = vec![0; 2048];
            let (n, source) = socket.recv_from(&mut bytes).unwrap();
            assert_eq!(source, addr);
            bytes.truncate(n);
            bytes
        };
        let result = Message::from_vec(&bytes).unwrap();
        assert_eq!(result.id(), 0x1234);
        assert_eq!(result.message_type(), MessageType::Response);
        result
    }

    #[test]
    fn hot_switch_nodata_and_shutdown() {
        let server = Server::start(
            &["127.0.0.1:0".parse().unwrap()],
            profile("192.0.2.2 *.dev.test"),
            vec![],
        )
        .unwrap();
        let addr = server.addrs()[0];
        assert!(server.update(profile(""), vec![addr]).is_err());
        assert_eq!(
            ask(addr, RecordType::A, false).answers()[0]
                .data()
                .to_string(),
            "192.0.2.2"
        );
        let missing = ask(addr, RecordType::AAAA, false);
        assert!(missing.answers().is_empty());
        assert_eq!(missing.response_code(), ResponseCode::NoError);
        server
            .update(profile("2001:db8::2 one.dev.test"), vec![])
            .unwrap();
        assert_eq!(
            ask(addr, RecordType::AAAA, true).answers()[0]
                .data()
                .to_string(),
            "2001:db8::2"
        );
        server.update(profile(""), vec![]).unwrap();
        assert_eq!(
            ask(addr, RecordType::A, false).response_code(),
            ResponseCode::ServFail
        );
        drop(server);
        let _socket = UdpSocket::bind(addr).unwrap();
    }

    #[test]
    fn udp_routes_respect_local_overrides_and_never_fall_back_to_default() {
        let local = ["127.0.0.1:0".parse().unwrap()];
        let fallback_logs = QueryLogs::default();
        let fallback = Server::start_with_logs(
            &local,
            profile("192.0.2.1 *.dev.test"),
            vec![],
            fallback_logs.clone(),
        )
        .unwrap();
        let private_logs = QueryLogs::default();
        let private = Server::start_with_logs(
            &local,
            profile("192.0.2.2 *.dev.test"),
            vec![],
            private_logs.clone(),
        )
        .unwrap();
        let mut p = profile(&format!(
            "192.0.2.3 one.dev.test\ndns://{} *.dev.test",
            private.addrs()[0]
        ));
        assert_eq!(p.rules.len(), 2);
        let logs = QueryLogs::default();
        logs.set_enabled(true);
        let default = fallback.addrs().to_vec();
        let proxy =
            Server::start_with_logs(&local, p.clone(), default.clone(), logs.clone()).unwrap();
        let addr = proxy.addrs()[0];
        let answer = || {
            ask(addr, RecordType::A, false).answers()[0]
                .data()
                .to_string()
        };
        assert_eq!(answer(), "192.0.2.3");
        assert_eq!(private_logs.counters().0, 0);
        p.rules.remove(0);
        proxy.update(p.clone(), default.clone()).unwrap();
        assert_eq!(answer(), "192.0.2.2");
        let expected = format!("分流 · {}", private.addrs()[0]);
        assert_eq!(logs.list()[0].source, expected);
        private.update(profile(""), vec![]).unwrap();
        assert_eq!(
            ask(addr, RecordType::A, false).response_code(),
            ResponseCode::ServFail
        );
        assert_eq!(logs.list()[0].source, expected);
        let failed = logs.list().remove(0);
        assert_eq!(failed.attempts.len(), 1);
        assert_eq!(failed.attempts[0].address, private.addrs()[0]);
        assert!(failed.attempts[0].outcome.contains("SERVFAIL"));
        assert_eq!(private_logs.counters().0, 2);
        assert_eq!(fallback_logs.counters().0, 0);
        let mut looping = p.clone();
        looping.rules[0].target = crate::Target::Dns(vec![addr]);
        assert!(proxy.update(looping, default.clone()).is_err());
        p.rules[0].domain = "*.other.test".into();
        proxy.update(p, default.clone()).unwrap();
        assert_eq!(answer(), "192.0.2.1");
        assert_eq!(logs.list()[0].source, default[0].to_string());
        assert_eq!(fallback_logs.counters().0, 1);
    }

    #[test]
    fn detects_only_distinct_synthetic_answers_for_random_test_names() {
        for (ips, expected) in [
            (["198.18.0.1", "198.19.255.254"], true),
            (["198.18.0.1", "198.18.0.1"], false),
            (["198.18.0.1", "198.20.0.1"], false),
            (["192.0.2.1", "192.0.2.2"], false),
        ] {
            let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
            udp.set_read_timeout(Some(Duration::from_secs(2))).unwrap();
            let addr = udp.local_addr().unwrap();
            let upstream = thread::spawn(move || {
                let mut buf = [0; 512];
                let mut previous = None;
                for ip in ips {
                    let (len, peer) = udp.recv_from(&mut buf).unwrap();
                    let mut msg = Message::from_vec(&buf[..len]).unwrap();
                    let query = msg.query().unwrap();
                    assert_eq!(query.query_type(), RecordType::A);
                    let name = query.name().clone();
                    assert!(is_probe(name.to_ascii().trim_end_matches('.')));
                    assert_ne!(previous.replace(name.clone()), Some(name.clone()));
                    msg.set_message_type(MessageType::Response)
                        .add_answer(Record::from_rdata(
                            name,
                            5,
                            RData::A(A(ip.parse().unwrap())),
                        ));
                    udp.send_to(&msg.to_vec().unwrap(), peer).unwrap();
                }
            });
            let detected = probe_fake_ip(addr);
            upstream.join().unwrap();
            assert_eq!(detected, expected);
        }
    }

    #[test]
    fn reject_wrong_id_then_retry_truncated_response_over_tcp() {
        let (udp, tcp) = bind_pair("127.0.0.1:0".parse().unwrap()).unwrap();
        let bad = UdpSocket::bind("127.0.0.1:0").unwrap();
        let pool = vec![bad.local_addr().unwrap(), udp.local_addr().unwrap()];
        let upstream = thread::spawn(move || {
            let mut raw = [0; 512];
            for (socket, id) in [(bad, 0x9999), (udp, 0x1234)] {
                socket
                    .set_read_timeout(Some(Duration::from_secs(3)))
                    .unwrap();
                let (n, peer) = socket.recv_from(&mut raw).unwrap();
                let mut msg = Message::from_vec(&raw[..n]).unwrap();
                msg.set_message_type(MessageType::Response)
                    .set_id(id)
                    .set_truncated(id == 0x1234);
                socket.send_to(&msg.to_vec().unwrap(), peer).unwrap();
            }
            let (mut stream, _) = tcp.accept().unwrap();
            let end = Instant::now() + ATTEMPT;
            let mut msg = Message::from_vec(&read_frame(&mut stream, end).unwrap()).unwrap();
            msg.set_message_type(MessageType::Response)
                .set_response_code(ResponseCode::NXDomain);
            write_frame(&mut stream, &msg.to_vec().unwrap(), end).unwrap();
        });
        let logs = QueryLogs::default();
        logs.set_enabled(true);
        let expected = pool[1].to_string();
        let wrong = pool[0];
        let server = Server::start_with_logs(
            &["127.0.0.1:0".parse().unwrap()],
            profile(""),
            pool,
            logs.clone(),
        )
        .unwrap();
        assert_eq!(
            ask(server.addrs()[0], RecordType::A, false).response_code(),
            ResponseCode::NXDomain
        );
        upstream.join().unwrap();
        let rows = logs.list();
        assert_eq!(rows.len(), 1);
        assert_eq!(rows[0].source, expected);
        assert_eq!(rows[0].result, "NXDOMAIN");
        let row = &rows[0];
        assert_eq!(row.transport, "UDP");
        let [bad, short, answer] = row.attempts.as_slice() else {
            panic!("{row:?}")
        };
        assert_eq!(bad.address, wrong);
        assert!(bad.outcome.contains("ID 不匹配"));
        assert_eq!(short.address.to_string(), expected);
        assert_eq!(short.transport, "UDP");
        assert!(short.outcome.contains("回退 TCP"));
        assert_eq!(answer.transport, "TCP");
        assert_eq!(answer.address, short.address);
        assert_eq!(answer.outcome, "NXDOMAIN");
        assert!(row.elapsed_us >= bad.elapsed_us + short.elapsed_us + answer.elapsed_us);
        assert_eq!(row.elapsed_us / 1000, row.elapsed_ms);
    }

    #[test]
    fn timeout_is_retained_after_successful_retry() {
        let silent = UdpSocket::bind("127.0.0.1:0").unwrap();
        let local = ["127.0.0.1:0".parse().unwrap()];
        let good = Server::start(&local, profile("192.0.2.9 one.dev.test"), vec![]).unwrap();
        let logs = QueryLogs::default();
        logs.set_enabled(true);
        let server = Server::start_with_logs(
            &local,
            profile(""),
            vec![silent.local_addr().unwrap(), good.addrs()[0]],
            logs.clone(),
        )
        .unwrap();
        let addr = server.addrs()[0];
        assert_eq!(
            ask(addr, RecordType::A, false).response_code(),
            ResponseCode::NoError
        );
        let row = logs.list().remove(0);
        assert_eq!(row.attempts.len(), 2);
        assert!(row.attempts[0].outcome.contains("超时"));
        assert_eq!(row.attempts[1].outcome, "NOERROR");
        assert_eq!(row.source, good.addrs()[0].to_string());
        server.update(profile(""), good.addrs().to_vec()).unwrap();
        ask(addr, RecordType::A, true);
        let row = logs.list().remove(0);
        assert_eq!(row.transport, "TCP");
        assert_eq!(row.attempts.len(), 1);
        assert_eq!(row.attempts[0].transport, "TCP");
    }

    #[test]
    fn legacy_logs_and_bounded_trace_payload() {
        let mut row: QueryLog = serde_json::from_value(serde_json::json!({
            "timestamp_ms":0,"domain":"a.test","qtype":"A","source":"本地规则",
            "result":"NOERROR","elapsed_ms":0,"profile":"Default"
        }))
        .unwrap();
        assert!(row.attempts.is_empty());
        assert!(row.transport.is_empty());
        assert_eq!(row.elapsed_us, 0);

        let mut trace = Trace::default();
        let address: SocketAddr = "[ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff%4294967295]:65535"
            .parse()
            .unwrap();
        for i in 0..MAX_ATTEMPTS + 3 {
            trace.record(UpstreamAttempt {
                address,
                elapsed_us: u64::MAX - i as u64,
                transport: "TCP".to_owned(),
                outcome: "网络错误 · ConnectionRefused".to_owned(),
            });
        }
        assert_eq!(trace.omitted, 3);
        assert_eq!(trace.attempts.len(), MAX_ATTEMPTS);
        assert_eq!(trace.attempts.first().unwrap().elapsed_us, u64::MAX);
        assert_eq!(
            trace.attempts.last().unwrap().elapsed_us,
            u64::MAX - (MAX_ATTEMPTS + 2) as u64
        );
        row.attempts = trace.attempts;
        row.transport = "UDP".to_owned();
        row.profile = "\u{1}".repeat(256);
        row.domain = "\\000".repeat(255);
        row.result = "f".repeat(640);
        row.source = format!("分流 · {address}");
        let size = serde_json::to_vec(&row).unwrap().len();
        assert!((size + 1) * LOG_CAPACITY + 2 < 8 * 1024 * 1024);
    }

    #[test]
    fn counters_and_logs_survive_profile_switches() {
        let logs = QueryLogs::default();
        let server = Server::start_with_logs(
            &["127.0.0.1:0".parse().unwrap()],
            profile("192.0.2.1 *.dev.test"),
            vec![],
            logs.clone(),
        )
        .unwrap();
        let addr = server.addrs()[0];
        let mut tx = ask(addr, RecordType::A, false).to_vec().unwrap().len();
        assert!(logs.list().is_empty());
        logs.set_enabled(true);
        tx += ask(addr, RecordType::A, true).to_vec().unwrap().len();
        let mut next = profile("");
        next.name = "next".into();
        server.update(next, vec![]).unwrap();
        tx += ask(addr, RecordType::AAAA, false).to_vec().unwrap().len();
        drop(server);
        let entries = logs.list();
        assert_eq!(entries.len(), 2);
        assert_eq!(entries[0].profile, "next");
        assert_eq!(entries[0].result, "SERVFAIL");
        assert_eq!(entries[0].qtype, "AAAA");
        assert_eq!(entries[1].profile, "test");
        assert_eq!(entries[1].domain, "one.dev.test");
        assert_eq!(entries[1].source, "本地规则");
        assert!(entries[1].attempts.is_empty());
        assert_eq!(entries[1].transport, "TCP");
        assert!(entries[1].result.contains("192.0.2.1"));
        logs.set_enabled(false);
        assert!(logs.list().is_empty());
        let rx = query(RecordType::A).to_vec().unwrap().len();
        assert_eq!(logs.counters(), (3, (rx * 3) as u64, tx as u64));
    }

    #[test]
    fn probes_are_invisible_and_clear_invalidates_pending_writes() {
        let logs = QueryLogs::default();
        logs.set_enabled(true);
        let state = Snapshot::new(&[], &profile("192.0.2.41 *.test"), vec![]).unwrap();
        let mut req = Message::new();
        req.add_query(Query::query(
            Name::from_ascii("HM-0123456789abcdef.TEST.").unwrap(),
            RecordType::A,
        ));
        let (_, counted) = state.answer(&req.to_vec().unwrap(), false, &logs).unwrap();
        assert!(!counted);
        assert!(logs.list().is_empty());
        assert_eq!(logs.counters(), (0, 0, 0));
        let raw = query(RecordType::AAAA).to_vec().unwrap();
        state.answer(&raw, false, &logs).unwrap();
        let mut row = logs.list().pop().unwrap();
        assert!(row.result.contains("NODATA"));
        let old = logs.begin(1).unwrap();
        logs.clear();
        logs.push(old, row.clone());
        assert!(logs.list().is_empty());
        let generation = logs.begin(1).unwrap();
        for i in 0..=500 {
            row.timestamp_ms = i;
            logs.push(generation, row.clone());
        }
        let entries = logs.list();
        assert_eq!(entries.len(), 500);
        assert_eq!(entries.first().unwrap().timestamp_ms, 500);
        assert_eq!(entries.last().unwrap().timestamp_ms, 1);
        logs.set_enabled(false);
        logs.set_enabled(true);
        logs.push(generation, row);
        assert!(logs.list().is_empty());
    }

    #[test]
    fn refuses_external_listener_and_bad_packets() {
        assert!(Server::start(&["0.0.0.0:0".parse().unwrap()], profile(""), vec![]).is_err());
        let state = Snapshot::new(&[], &profile(""), vec![]).unwrap();
        assert!(
            state
                .answer(&[1, 2, 3], false, &QueryLogs::default())
                .is_err()
        );
        let packet = Message::new().to_vec().unwrap();
        assert_eq!(
            Message::from_vec(
                &state
                    .answer(&packet, false, &QueryLogs::default())
                    .unwrap()
                    .0
            )
            .unwrap()
            .response_code(),
            ResponseCode::FormErr
        );
    }
}
