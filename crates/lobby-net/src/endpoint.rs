use crate::error::{Error, io};
use crate::portmap::{self, PortMapping, Router};
use crate::stun;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

/// The STUN servers asked when none are configured.
pub const DEFAULT_STUN: [&str; 2] = ["stun.l.google.com:19302", "stun.cloudflare.com:3478"];
const PUNCH: &[u8] = b"btm-lobby punch";
const PUNCH_EVERY: Duration = Duration::from_millis(250);

/// The address of the endpoint's port from outside.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Outside {
    pub addr: SocketAddrV4,
    /// Two STUN servers saw different addresses: the router maps per destination.
    pub symmetric: bool,
    /// The router forwards the port (NAT-PMP or UPnP), and `addr` is the forwarded address.
    pub forwarded: bool,
}

/// Whether the endpoint hosts (and asks its router to forward the port) or joins.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Role {
    Host,
    Guest,
}

/// Internet settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Config {
    /// STUN servers, `host:port`.
    pub stun: Vec<String>,
    /// Used by a host only.
    pub router: Router,
    /// How often STUN is asked again while the endpoint is held, which keeps the router's mapping alive.
    pub keepalive: Duration,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            stun: DEFAULT_STUN.iter().map(|s| s.to_string()).collect(),
            router: Router::Ask,
            keepalive: Duration::from_secs(5),
        }
    }
}

/// How an endpoint learns its outside address.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Mode {
    /// STUN and, for a host, the router.
    Internet(Config),
    /// Nothing is asked: the port is bound on 127.0.0.1 and that is its outside address.
    Loopback,
}

impl Mode {
    /// `Loopback` when `BTM_LOBBY_NET=loopback`, else `Internet` with the default config.
    pub fn from_env() -> Mode {
        Mode::from_var(std::env::var("BTM_LOBBY_NET").ok().as_deref())
    }

    fn from_var(v: Option<&str>) -> Mode {
        match v.map(str::trim) {
            Some("loopback") => Mode::Loopback,
            _ => Mode::Internet(Config::default()),
        }
    }
}

/// A UDP port held while the player is in a room (docs/DESIGN.md 4).
pub struct Endpoint {
    sock: Arc<UdpSocket>,
    port: u16,
    mode: Mode,
    outside: Arc<Mutex<Option<Outside>>>,
    keep: Option<Keepalive>,
    mapping: Option<PortMapping>,
}

/// What `Endpoint::release` gives back: the port, closed, for btm to bind, and the router's mapping, which keeps renewing its lease
/// until dropped. Keep it until btm exits.
#[derive(Debug)]
pub struct Released {
    pub port: u16,
    pub mapping: Option<PortMapping>,
}

impl Endpoint {
    /// Binds UDP `port` (any free port with None): on 127.0.0.1 in loopback mode, on every interface otherwise.
    pub fn bind(port: Option<u16>, mode: Mode) -> Result<Endpoint, Error> {
        let ip = match mode {
            Mode::Loopback => Ipv4Addr::LOCALHOST,
            Mode::Internet(_) => Ipv4Addr::UNSPECIFIED,
        };
        let sock = UdpSocket::bind((ip, port.unwrap_or(0))).map_err(|e| {
            io(
                format_args!("cannot bind UDP port {}", port.unwrap_or(0)),
                e,
            )
        })?;
        let port = sock
            .local_addr()
            .map_err(|e| io("cannot read the bound port", e))?
            .port();
        Ok(Endpoint {
            sock: Arc::new(sock),
            port,
            mode,
            outside: Arc::new(Mutex::new(None)),
            keep: None,
            mapping: None,
        })
    }

    /// Binds in loopback mode.
    pub fn loopback(port: Option<u16>) -> Result<Endpoint, Error> {
        Endpoint::bind(port, Mode::Loopback)
    }

    /// Binds in the mode `BTM_LOBBY_NET` names (`Mode::from_env`).
    pub fn from_env(port: Option<u16>) -> Result<Endpoint, Error> {
        Endpoint::bind(port, Mode::from_env())
    }

    pub fn port(&self) -> u16 {
        self.port
    }

    pub fn is_loopback(&self) -> bool {
        self.mode == Mode::Loopback
    }

    /// The outside address: the last `discover`, updated by the keepalive when STUN sees another address. None before `discover`.
    pub fn outside(&self) -> Option<Outside> {
        *self.outside.lock().unwrap()
    }

    /// Learns the port's outside address: asks the STUN servers and, for a host, the router (both at once), then starts asking STUN
    /// again every `keepalive` while the endpoint is held. Blocks up to 7.5 s. Loopback: 127.0.0.1 and the port, at once.
    ///
    /// The router's mapping is used only when its outside IP is the one STUN saw (otherwise another router is in the way), or when no
    /// STUN server answered. Called again, it keeps a mapping it already has.
    pub fn discover(&mut self, role: Role) -> Result<Outside, Error> {
        let config = match &self.mode {
            Mode::Loopback => {
                let o = Outside {
                    addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, self.port),
                    symmetric: false,
                    forwarded: false,
                };
                *self.outside.lock().unwrap() = Some(o);
                return Ok(o);
            }
            Mode::Internet(c) => c.clone(),
        };
        // the keepalive reads the socket: it must stop before the probe does
        self.keep = None;
        let port = self.port;
        let asking = match (role, &self.mapping) {
            (Role::Host, None) => portmap::targets(&config.router)
                .map(|t| std::thread::spawn(move || portmap::map(port, t))),
            _ => None,
        };
        let got = stun::probe(&self.sock, &config.stun).map_err(|e| io("STUN", e))?;
        let mapping = asking
            .and_then(|t| t.join().ok().flatten())
            .or(self.mapping.take());
        let answers: Vec<SocketAddrV4> = got.iter().filter_map(|(_, a)| *a).collect();
        let mut symmetric = answers
            .first()
            .is_some_and(|f| answers.iter().any(|x| x != f));
        // asked again while held, the one whose answer made the address first
        let answered: Vec<SocketAddr> = got
            .iter()
            .filter(|(_, a)| a.is_some())
            .map(|(s, _)| *s)
            .collect();
        let (addr, forwarded) = match (answers.first(), mapping) {
            (Some(f), Some(m)) if m.external().ip() == f.ip() => {
                let e = m.external();
                self.mapping = Some(m);
                symmetric = false;
                (e, true)
            }
            (Some(f), Some(m)) => {
                log::warn!(
                    "the router forwards a port at {}, but STUN saw this machine at {}: another router is in the way, the forwarded port is not used",
                    m.external(),
                    f.ip()
                );
                (*f, false)
            }
            (Some(f), None) => (*f, false),
            (None, Some(m)) => {
                let e = m.external();
                self.mapping = Some(m);
                (e, true)
            }
            (None, None) => return Err(Error::NoAnswer),
        };
        if symmetric {
            log::warn!(
                "two STUN servers saw this port at different addresses: the router maps per destination"
            );
        }
        let o = Outside {
            addr,
            symmetric,
            forwarded,
        };
        *self.outside.lock().unwrap() = Some(o);
        if !answered.is_empty() {
            self.keep = Some(Keepalive::start(
                self.sock.clone(),
                answered,
                self.outside.clone(),
                config.keepalive,
            ));
        }
        Ok(o)
    }

    /// Sends small datagrams from the port to every target, at once and every 250 ms until `duration` has passed: the hole punch.
    /// Returns how many were sent. Blocks for `duration`.
    pub fn punch(&self, targets: &[SocketAddr], duration: Duration) -> usize {
        let start = Instant::now();
        let mut sent = 0;
        loop {
            for t in targets {
                match self.sock.send_to(PUNCH, t) {
                    Ok(_) => sent += 1,
                    Err(e) => log::warn!("punch to {t}: {e}"),
                }
            }
            if start.elapsed() + PUNCH_EVERY > duration {
                return sent;
            }
            std::thread::sleep(PUNCH_EVERY);
        }
    }

    /// Stops the keepalive and closes the socket, so btm can bind the port. Blocks up to about 100 ms.
    pub fn release(mut self) -> Released {
        self.keep = None;
        drop(self.sock);
        Released {
            port: self.port,
            mapping: self.mapping,
        }
    }
}

/// The thread that asks STUN again while the endpoint is held.
struct Keepalive {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Keepalive {
    fn start(
        sock: Arc<UdpSocket>,
        servers: Vec<SocketAddr>,
        outside: Arc<Mutex<Option<Outside>>>,
        every: Duration,
    ) -> Keepalive {
        let stop = Arc::new(AtomicBool::new(false));
        let st = stop.clone();
        let thread = std::thread::Builder::new()
            .name("stun-keepalive".into())
            .spawn(move || {
                let _ = sock.set_read_timeout(Some(Duration::from_millis(100)));
                let mut pending: Vec<btm_net::stun::Txid> = Vec::new();
                let mut last = Instant::now();
                let mut buf = [0u8; 2048];
                while !st.load(Ordering::SeqCst) {
                    if last.elapsed() >= every {
                        last = Instant::now();
                        pending = servers.iter().map(|_| stun::random::<12>()).collect();
                        for (a, t) in servers.iter().zip(&pending) {
                            let _ = sock.send_to(&btm_net::stun::request(t), a);
                        }
                    }
                    match sock.recv_from(&mut buf) {
                        Ok((n, from)) => {
                            // only the first server's answer moves the address, as it made it
                            if servers.first() == Some(&from)
                                && let Some(seen) = pending
                                    .first()
                                    .and_then(|t| btm_net::stun::response(t, &buf[..n]))
                            {
                                update(&outside, seen);
                            }
                        }
                        Err(e)
                            if matches!(
                                e.kind(),
                                std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                            ) => {}
                        // Windows reports an ICMP unreachable for an earlier send here; don't spin on it
                        Err(_) => std::thread::sleep(Duration::from_millis(10)),
                    }
                }
            })
            .ok();
        Keepalive { stop, thread }
    }
}

/// This machine's address on its own network: the one it would send to the internet from. None
/// when that isn't a private address.
pub fn lan_address() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0)).ok()?;
    // connecting a UDP socket only picks the route: nothing is sent
    sock.connect((Ipv4Addr::new(8, 8, 8, 8), 53)).ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
        _ => None,
    }
}

/// Whether `ip` is a public (global unicast) address: not loopback, private, link-local,
/// shared (100.64/10), documentation, benchmarking, multicast, reserved, broadcast or unspecified.
pub fn is_public(ip: Ipv4Addr) -> bool {
    let [a, b, c, _] = ip.octets();
    !(a == 0
        || a == 10
        || a == 127
        || a >= 224
        || (a == 100 && (64..128).contains(&b))
        || (a == 169 && b == 254)
        || (a == 172 && (16..32).contains(&b))
        || (a == 192 && b == 168)
        || (a == 192 && b == 0 && (c == 0 || c == 2))
        || (a == 198 && (b == 18 || b == 19))
        || (a == 198 && b == 51 && c == 100)
        || (a == 203 && b == 0 && c == 113))
}

fn update(outside: &Mutex<Option<Outside>>, seen: SocketAddrV4) {
    let mut o = outside.lock().unwrap();
    let Some(cur) = o.as_mut() else { return };
    // a forwarded port stays the router's: only its IP can move
    let next = if cur.forwarded {
        SocketAddrV4::new(*seen.ip(), cur.addr.port())
    } else {
        seen
    };
    if next != cur.addr {
        log::info!("this port's address from outside changed to {next}");
        cur.addr = next;
    }
}

impl Drop for Keepalive {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_mode_comes_from_the_variable() {
        assert_eq!(Mode::from_var(Some("loopback")), Mode::Loopback);
        assert_eq!(Mode::from_var(Some(" loopback\n")), Mode::Loopback);
        assert_eq!(Mode::from_var(None), Mode::Internet(Config::default()));
        assert_eq!(
            Mode::from_var(Some("internet")),
            Mode::Internet(Config::default())
        );
    }

    #[test]
    fn only_global_unicast_addresses_are_public() {
        for ip in [
            "8.8.8.8",
            "1.1.1.1",
            "93.184.216.34",
            "100.63.0.1",
            "100.128.0.1",
            "172.32.0.1",
            "223.255.255.254",
        ] {
            assert!(is_public(ip.parse().unwrap()), "{ip}");
        }
        for ip in [
            "0.0.0.0",
            "0.1.2.3",
            "10.0.0.1",
            "100.64.0.1",
            "100.127.255.254",
            "127.0.0.1",
            "127.1.2.3",
            "169.254.1.1",
            "172.16.0.1",
            "172.31.255.255",
            "192.0.0.8",
            "192.0.2.1",
            "192.168.1.1",
            "198.18.0.1",
            "198.19.255.255",
            "198.51.100.1",
            "203.0.113.5",
            "224.0.0.1",
            "239.255.255.250",
            "240.0.0.1",
            "255.255.255.255",
        ] {
            assert!(!is_public(ip.parse().unwrap()), "{ip}");
        }
    }

    #[test]
    fn the_keepalive_moves_only_the_ip_of_a_forwarded_port() {
        let at = |s: &str| s.parse::<SocketAddrV4>().unwrap();
        let o = Mutex::new(Some(Outside {
            addr: at("203.0.113.5:4000"),
            symmetric: false,
            forwarded: true,
        }));
        update(&o, at("203.0.113.5:61000"));
        assert_eq!(o.lock().unwrap().unwrap().addr, at("203.0.113.5:4000"));
        update(&o, at("198.51.100.1:61000"));
        assert_eq!(o.lock().unwrap().unwrap().addr, at("198.51.100.1:4000"));
        let o = Mutex::new(Some(Outside {
            addr: at("203.0.113.5:4000"),
            symmetric: false,
            forwarded: false,
        }));
        update(&o, at("203.0.113.5:61000"));
        assert_eq!(o.lock().unwrap().unwrap().addr, at("203.0.113.5:61000"));
    }
}
