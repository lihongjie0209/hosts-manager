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
use std::{
    io::{self, Read, Write},
    net::{IpAddr, SocketAddr, TcpListener, TcpStream, UdpSocket},
    sync::{
        Arc, Mutex, RwLock,
        atomic::{AtomicBool, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

const WORKERS: usize = 16;
const POLL: Duration = Duration::from_millis(40);
const ATTEMPT: Duration = Duration::from_millis(900);
const MAX_FRAME: usize = u16::MAX as usize;

struct Snapshot {
    index: RuleIndex,
    upstreams: Vec<SocketAddr>,
}

impl Snapshot {
    fn new(addrs: &[SocketAddr], profile: &Profile, upstreams: Vec<SocketAddr>) -> Result<Self> {
        for addr in &upstreams {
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
            index: RuleIndex::new(profile),
            upstreams,
        })
    }

    fn answer(&self, raw: &[u8], tcp: bool) -> Result<Vec<u8>> {
        let request = Message::from_vec(raw)?;
        ensure!(
            request.message_type() == MessageType::Query,
            "expected query"
        );
        let mut reply = Message::error_msg(request.id(), request.op_code(), ResponseCode::NoError);
        reply
            .set_recursion_available(true)
            .set_recursion_desired(request.recursion_desired());
        let [query] = request.queries() else {
            reply.set_response_code(ResponseCode::FormErr);
            return Ok(reply.to_vec()?);
        };
        reply.add_query(query.clone());
        if request.op_code() != OpCode::Query || query.query_class() != DNSClass::IN {
            reply.set_response_code(ResponseCode::NotImp);
            return Ok(reply.to_vec()?);
        }
        let limit = if tcp {
            MAX_FRAME
        } else {
            usize::from(request.max_payload()).clamp(512, 1232)
        };
        let ips = self.index.lookup(&query.name().to_ascii());
        if ips.is_empty() {
            // Preserve the original wire representation, including EDNS options.
            let deadline = Instant::now() + Duration::from_secs(3);
            for &upstream in &self.upstreams {
                if Instant::now() >= deadline {
                    break;
                }
                let end = deadline.min(Instant::now() + ATTEMPT);
                if let Ok(bytes) = forward(upstream, raw, &request, tcp, end) {
                    if bytes.len() <= limit {
                        return Ok(bytes);
                    }
                    return Ok(reply.truncate().to_vec()?);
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
            return Ok(reply.truncate().to_vec()?);
        }
        Ok(bytes)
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

fn forward(
    addr: SocketAddr,
    raw: &[u8],
    request: &Message,
    tcp: bool,
    end: Instant,
) -> Result<Vec<u8>> {
    let check = |bytes: &[u8]| -> Result<Message> {
        let r = Message::from_vec(bytes)?;
        ensure!(
            r.message_type() == MessageType::Response
                && r.op_code() == request.op_code()
                && r.id() == request.id()
                && r.queries() == request.queries(),
            "mismatched DNS response"
        );
        ensure!(
            r.response_code() != ResponseCode::ServFail,
            "upstream failure"
        );
        Ok(r)
    };
    if !tcp {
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
        if !check(&buf)?.truncated() {
            return Ok(buf);
        }
    }
    let mut stream = TcpStream::connect_timeout(&addr, remaining(end)?)?;
    write_frame(&mut stream, raw, end)?;
    let bytes = read_frame(&mut stream, end)?;
    ensure!(!check(&bytes)?.truncated(), "truncated TCP response");
    Ok(bytes)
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
        if let Ok(bytes) = forward(*addr, &wire, &q, false, end.min(Instant::now() + ATTEMPT))
            && Message::from_vec(&bytes)?.response_code() == ResponseCode::NoError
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
    fn run(self, snapshot: &Snapshot) -> Result<()> {
        match self {
            Self::Udp(socket, addr, bytes) => {
                socket.send_to(&snapshot.answer(&bytes, false)?, addr)?;
            }
            Self::Tcp(mut stream) => {
                // Accepted sockets can inherit nonblocking mode on Windows.
                stream.set_nonblocking(false)?;
                let bytes = read_frame(&mut stream, Instant::now() + ATTEMPT)?;
                let reply = snapshot.answer(&bytes, true)?;
                write_frame(&mut stream, &reply, Instant::now() + ATTEMPT)?;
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
            let (rx, stop, state) = (rx.clone(), server.stop.clone(), server.snapshot.clone());
            server.threads.push(thread::Builder::new().spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    let job = rx.lock().unwrap().recv_timeout(POLL);
                    let Ok(job) = job else { continue };
                    let snapshot = state.read().unwrap().clone();
                    let _ = job.run(&snapshot);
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
    fn reject_wrong_id_then_retry_truncated_response_over_tcp() {
        let udp = UdpSocket::bind("127.0.0.1:0").unwrap();
        let bad = UdpSocket::bind("127.0.0.1:0").unwrap();
        let tcp = TcpListener::bind(udp.local_addr().unwrap()).unwrap();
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
        let server = Server::start(&["127.0.0.1:0".parse().unwrap()], profile(""), pool).unwrap();
        assert_eq!(
            ask(server.addrs()[0], RecordType::A, false).response_code(),
            ResponseCode::NXDomain
        );
        upstream.join().unwrap();
    }

    #[test]
    fn refuses_external_listener_and_bad_packets() {
        assert!(Server::start(&["0.0.0.0:0".parse().unwrap()], profile(""), vec![]).is_err());
        let state = Snapshot::new(&[], &profile(""), vec![]).unwrap();
        assert!(state.answer(&[1, 2, 3], false).is_err());
        let packet = Message::new().to_vec().unwrap();
        assert_eq!(
            Message::from_vec(&state.answer(&packet, false).unwrap())
                .unwrap()
                .response_code(),
            ResponseCode::FormErr
        );
    }
}
