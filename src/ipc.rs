//! Authenticated local requests. The service never opens a user-supplied cache
//! path when elevated. Only the bootstrap connection carries the session key.
use anyhow::{Context, Result, bail, ensure};
use fs2::FileExt;
use hmac_sha256::HMAC;
use rand::{RngCore, rngs::OsRng};
use std::{
    env, fs,
    io::{self, Read, Write},
    net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
    thread,
    time::{Duration, Instant},
};
use tempfile::NamedTempFile;

pub const SHUTDOWN: &[u8] = b"\0hosts-manager-shutdown";
const LIMIT: usize = 8 * 1024 * 1024;
const AUTH_TIMEOUT: Duration = Duration::from_secs(2);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(90);
const LOCAL: Ipv4Addr = Ipv4Addr::LOCALHOST;
type Secret = [u8; 32];

fn random() -> Secret {
    let mut bytes = [0; 32];
    OsRng.fill_bytes(&mut bytes);
    bytes
}

fn read<const N: usize>(source: &mut impl Read) -> io::Result<[u8; N]> {
    let mut bytes = [0; N];
    source.read_exact(&mut bytes)?;
    Ok(bytes)
}

// Per-read socket timeouts alone allow a peer trickling bytes to starve
// other clients indefinitely. Limit the entire incoming request instead.
struct TimedReader<'a> {
    stream: &'a TcpStream,
    deadline: Instant,
}

impl Read for TimedReader<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let remaining = self.deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        self.stream.set_read_timeout(Some(remaining))?;
        self.stream.read(buf)
    }
}

fn connect(port: u16) -> io::Result<TcpStream> {
    let addr = SocketAddr::from((LOCAL, port));
    let socket = TcpStream::connect_timeout(&addr, AUTH_TIMEOUT)?;
    set_timeouts(&socket)?;
    Ok(socket)
}

fn set_timeouts(stream: &TcpStream) -> io::Result<()> {
    stream.set_nodelay(true)?;
    stream.set_read_timeout(Some(AUTH_TIMEOUT))?;
    stream.set_write_timeout(Some(AUTH_TIMEOUT))
}

struct Session {
    port: u16,
    key: Secret,
}

impl Session {
    fn load(cache: &Path) -> io::Result<Self> {
        let mut file = fs::File::open(cache)?;
        Ok(Self {
            port: u16::from_be_bytes(read(&mut file)?),
            key: read(&mut file)?,
        })
    }

    fn persist(&self, path: &Path) -> Result<()> {
        let mut file = NamedTempFile::new_in(path.parent().unwrap())?;
        file.write_all(&self.port.to_be_bytes())?;
        file.write_all(&self.key)?;
        file.as_file().sync_all()?;
        file.persist(path)?;
        Ok(())
    }

    // A stale port may now belong to another service. Demand proof of the
    // cached key before sending any configuration or accepting a response.
    fn authenticate(&self) -> Result<(TcpStream, HMAC)> {
        let mut stream = connect(self.port)?;
        let client = random();
        stream.write_all(&client)?;
        let server: Secret = read(&mut stream)?;
        let tag = transcript(&self.key, client, server);
        ensure!(
            tag.clone().finalize_verify(&read(&mut stream)?),
            "后台身份验证失败"
        );
        Ok((stream, tag))
    }
}

fn transcript(key: &Secret, client: Secret, server: Secret) -> HMAC {
    let mut tag = HMAC::new(key);
    tag.update(b"hosts-manager/ipc/1");
    tag.update(client);
    tag.update(server);
    tag
}

fn send(stream: &mut TcpStream, mut tag: HMAC, kind: u8, bytes: &[u8]) -> Result<()> {
    ensure!(bytes.len() <= LIMIT, "消息超过 8 MiB");
    let size = (bytes.len() as u32).to_be_bytes();
    tag.update([kind]);
    tag.update(size);
    tag.update(bytes);
    stream.write_all(&[kind])?;
    stream.write_all(&size)?;
    stream.write_all(bytes)?;
    stream.write_all(&tag.finalize())?;
    Ok(())
}

fn receive(stream: &mut impl Read, mut tag: HMAC) -> Result<(u8, Vec<u8>)> {
    let [kind] = read(stream)?;
    let size = read(stream)?;
    let len = u32::from_be_bytes(size) as usize;
    ensure!(len <= LIMIT, "消息超过 8 MiB");
    let mut bytes = vec![0; len];
    stream.read_exact(&mut bytes)?;
    tag.update([kind]);
    tag.update(size);
    tag.update(&bytes);
    ensure!(tag.finalize_verify(&read(stream)?), "消息认证失败");
    Ok((kind, bytes))
}

fn launch(port: u16, dir: &Path, sandbox: bool) -> Result<Child> {
    let exe = env::current_exe()?;
    let mut command = if sandbox {
        let mut command = Command::new(exe);
        command.arg("__serve").arg(port.to_string()).arg(dir);
        command
    } else {
        elevated(&exe, port)
    };
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        command.creation_flags(0x08000000); // CREATE_NO_WINDOW
    }
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        command.process_group(0);
    }
    Ok(command
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()?)
}

#[cfg(target_os = "linux")]
fn elevated(exe: &Path, port: u16) -> Command {
    let mut command = Command::new("/usr/bin/pkexec");
    command.arg(exe).arg("__serve").arg(port.to_string());
    command
}

#[cfg(target_os = "macos")]
fn elevated(exe: &Path, port: u16) -> Command {
    let mut command = Command::new("/usr/bin/osascript");
    command.arg("-e").arg(r#"on run argv
        do shell script (quoted form of (item 1 of argv) & " __serve " & item 2 of argv & " </dev/null >/dev/null 2>&1 &") with administrator privileges
    end run"#).arg(exe).arg(port.to_string());
    command
}

#[cfg(windows)]
fn elevated(exe: &Path, port: u16) -> Command {
    let mut command = Command::new("powershell.exe");
    command.env("HOSTS_MANAGER_EXE", exe)
        .args(["-NoProfile", "-NonInteractive", "-WindowStyle", "Hidden", "-Command"])
        .arg(format!("Start-Process -ErrorAction Stop -FilePath $env:HOSTS_MANAGER_EXE -ArgumentList '__serve {port}' -Verb RunAs -WindowStyle Hidden"));
    command
}

fn bootstrap(dir: &Path, sandbox: bool, cache: &Path) -> Result<Session> {
    let listener = TcpListener::bind((LOCAL, 0))?;
    listener.set_nonblocking(true)?;
    let mut child = launch(listener.local_addr()?.port(), dir, sandbox)
        .context("无法启动后台服务，请检查系统授权工具")?;
    let deadline = Instant::now() + RESPONSE_TIMEOUT;
    let mut exited = false;
    loop {
        match listener.accept() {
            Ok((mut stream, _)) => {
                set_timeouts(&stream)?;
                let session = Session {
                    port: u16::from_be_bytes(read(&mut stream)?),
                    key: read(&mut stream)?,
                };
                session.persist(cache)?;
                stream.write_all(b"OK")?;
                thread::spawn(move || {
                    let _ = child.wait();
                });
                return Ok(session);
            }
            Err(err) if err.kind() == io::ErrorKind::WouldBlock => {}
            Err(err) => return Err(err.into()),
        }
        if !exited && let Some(status) = child.try_wait()? {
            // macOS and Windows launchers can exit before the service connects.
            ensure!(
                status.success() && !sandbox && !cfg!(target_os = "linux"),
                "后台服务启动失败或未获授权 ({status})"
            );
            exited = true;
        }
        ensure!(Instant::now() < deadline, "等待后台服务授权超时");
        thread::sleep(Duration::from_millis(40));
    }
}

fn cache_dir(dir: &Path, sandbox: bool) -> Result<PathBuf> {
    let path = dir.join(if sandbox {
        ".sandbox-session"
    } else {
        ".system-session"
    });
    let mut builder = fs::DirBuilder::new();
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        builder.mode(0o700);
    }
    builder.recursive(true).create(&path)?;
    let meta = path.symlink_metadata()?;
    ensure!(meta.is_dir(), "后台凭证目录无效");
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        // SAFETY: geteuid has no preconditions or arguments.
        ensure!(
            meta.uid() == unsafe { libc::geteuid() } && meta.mode() & 0o077 == 0,
            "后台凭证目录所有者或权限错误"
        );
    }
    Ok(path)
}

pub fn request(dir: &Path, sandbox: bool, start: bool, payload: &[u8]) -> Result<Vec<u8>> {
    ensure!(payload.len() <= LIMIT, "消息超过 8 MiB");
    let folder = cache_dir(dir, sandbox)?;
    let cache = folder.join("session");
    let guard = fs::File::options()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .open(folder.join("request.lock"))?;
    guard
        .try_lock_exclusive()
        .context("另一个客户端正在处理请求")?;
    let (mut stream, tag) = match Session::load(&cache)
        .ok()
        .and_then(|s| s.authenticate().ok())
    {
        Some(channel) => channel,
        None if start => bootstrap(dir, sandbox, &cache)?.authenticate()?,
        None => bail!("后台服务未运行"),
    };
    // Never replay a command after sending it. An interrupted response does
    // not mean that the command failed to commit.
    stream.set_read_timeout(Some(RESPONSE_TIMEOUT))?;
    send(&mut stream, tag.clone(), 0, payload)?;
    match receive(&mut stream, tag)? {
        (1, reply) => {
            if reply == SHUTDOWN {
                let _ = fs::remove_file(cache);
            }
            Ok(reply)
        }
        (2, error) => bail!("{}", String::from_utf8_lossy(&error)),
        _ => bail!("后台响应格式无效"),
    }
}

fn process(
    mut stream: TcpStream,
    key: &Secret,
    handler: &mut impl FnMut(&[u8]) -> Result<Vec<u8>>,
) -> Result<bool> {
    set_timeouts(&stream)?;
    let mut reader = TimedReader {
        stream: &stream,
        deadline: Instant::now() + AUTH_TIMEOUT,
    };
    let client = read(&mut reader)?;
    let server = random();
    let tag = transcript(key, client, server);
    (&stream).write_all(&server)?;
    (&stream).write_all(&tag.clone().finalize())?;
    let (kind, request) = receive(&mut reader, tag.clone())?;
    ensure!(kind == 0, "无效的请求类型");
    match handler(&request) {
        Ok(reply) if reply == SHUTDOWN => {
            let _ = send(&mut stream, tag, 1, &reply);
            return Ok(true);
        }
        Ok(reply) if reply.len() <= LIMIT => send(&mut stream, tag, 1, &reply)?,
        Ok(_) => send(&mut stream, tag, 2, "后台响应超过 8 MiB".as_bytes())?,
        Err(err) => send(&mut stream, tag, 2, format!("{err:#}").as_bytes())?,
    }
    Ok(false)
}

pub fn serve(port: u16, mut handler: impl FnMut(&[u8]) -> Result<Vec<u8>>) -> Result<()> {
    let listener = TcpListener::bind((LOCAL, 0))?;
    let key = random();
    let mut callback = connect(port)?;
    callback.write_all(&listener.local_addr()?.port().to_be_bytes())?;
    callback.write_all(&key)?;
    ensure!(
        read::<2>(&mut callback)? == *b"OK",
        "客户端没有确认后台凭证"
    );
    drop(callback);
    for stream in listener.incoming() {
        // Malformed, unauthenticated, or interrupted requests are local to
        // the connection; they must not terminate the DNS service.
        let stream = match stream {
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::Interrupted
                        | io::ErrorKind::ConnectionAborted
                        | io::ErrorKind::ConnectionReset
                ) =>
            {
                continue;
            }
            other => other?,
        };
        if matches!(process(stream, &key, &mut handler), Ok(true)) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_roundtrip_wrong_key_error_and_shutdown() -> Result<()> {
        let dir = tempfile::tempdir()?;
        let listener = TcpListener::bind((LOCAL, 0))?;
        let port = listener.local_addr()?.port();
        let worker = thread::spawn(move || {
            let mut count = 0;
            serve(port, |payload| {
                count += 1;
                match payload {
                    b"fail" => bail!("拒绝测试请求"),
                    b"stop" => Ok(SHUTDOWN.to_vec()),
                    _ => Ok(payload.to_vec()),
                }
            })?;
            Ok::<_, anyhow::Error>(count)
        });
        let (mut stream, _) = listener.accept()?;
        let session = Session {
            port: u16::from_be_bytes(read(&mut stream)?),
            key: read(&mut stream)?,
        };
        let path = cache_dir(dir.path(), true)?.join("session");
        session.persist(&path)?;
        stream.write_all(b"OK")?;

        let invalid = Session {
            port: session.port,
            key: random(),
        };
        assert!(invalid.authenticate().is_err());
        assert!(request(dir.path(), false, false, b"wrong mode").is_err());
        let payload = vec![43; 65536];
        assert_eq!(request(dir.path(), true, false, &payload)?, payload);
        let err = request(dir.path(), true, false, b"fail").unwrap_err();
        assert_eq!(err.to_string(), "拒绝测试请求");
        assert_eq!(request(dir.path(), true, false, b"stop")?, SHUTDOWN);
        assert!(!path.exists());
        assert_eq!(worker.join().unwrap()?, 3);
        Ok(())
    }

    #[test]
    fn no_launch_past_limit_or_without_permission() -> Result<()> {
        let dir = tempfile::tempdir()?;
        assert!(request(dir.path(), true, false, b"probe").is_err());
        assert!(request(dir.path(), true, true, &vec![0; LIMIT + 1]).is_err());
        Ok(())
    }

    #[cfg(unix)]
    #[test]
    fn session_cache_is_private() -> Result<()> {
        use std::os::unix::fs::MetadataExt;
        let dir = tempfile::tempdir()?;
        let folder = cache_dir(dir.path(), false)?;
        let cache = folder.join("session");
        Session {
            port: 1,
            key: random(),
        }
        .persist(&cache)?;
        assert_eq!(folder.metadata()?.mode() & 0o077, 0);
        assert_eq!(cache.metadata()?.mode() & 0o077, 0);
        Ok(())
    }
}
