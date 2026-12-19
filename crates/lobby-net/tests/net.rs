//! The endpoint on loopback: fake STUN servers and a fake NAT-PMP gateway on 127.0.0.1, the punch, and giving the port back.
use btm_net::stun;
use lobby_net::{Config, Endpoint, Error, Mode, Outside, Role, Router};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

fn at(s: &str) -> SocketAddrV4 {
    s.parse().unwrap()
}

/// A UDP server on 127.0.0.1 that answers each datagram with what `answer` makes of it (nothing for None), and records them.
struct Fake {
    addr: SocketAddrV4,
    seen: Arc<Mutex<Vec<Vec<u8>>>>,
    stop: Arc<AtomicBool>,
}

impl Fake {
    fn start(answer: impl Fn(&[u8]) -> Option<Vec<u8>> + Send + 'static) -> Fake {
        let sock = UdpSocket::bind("127.0.0.1:0").unwrap();
        let SocketAddr::V4(addr) = sock.local_addr().unwrap() else {
            unreachable!()
        };
        sock.set_read_timeout(Some(Duration::from_millis(20)))
            .unwrap();
        let (seen, stop) = (
            Arc::new(Mutex::new(Vec::new())),
            Arc::new(AtomicBool::new(false)),
        );
        let (sn, st) = (seen.clone(), stop.clone());
        std::thread::spawn(move || {
            let mut buf = [0u8; 2048];
            while !st.load(Ordering::SeqCst) {
                if let Ok((n, from)) = sock.recv_from(&mut buf) {
                    sn.lock().unwrap().push(buf[..n].to_vec());
                    if let Some(r) = answer(&buf[..n]) {
                        let _ = sock.send_to(&r, from);
                    }
                }
            }
        });
        Fake { addr, seen, stop }
    }

    fn seen(&self) -> Vec<Vec<u8>> {
        self.seen.lock().unwrap().clone()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
    }
}

/// A STUN server that says the request came from `*seen`.
fn stun_server(seen: Arc<Mutex<SocketAddrV4>>) -> Fake {
    Fake::start(move |d| {
        stun::txid_of(d).map(|t| stun::make_response(&t, *seen.lock().unwrap(), true))
    })
}

/// A NAT-PMP gateway whose outside IP is `ip` and that grants leases of `life` seconds.
fn natpmp_gateway(ip: Ipv4Addr, life: u32) -> Fake {
    Fake::start(move |d| match d {
        [0, 0] => Some([&[0, 128, 0, 0, 0, 0, 0, 1][..], &ip.octets()].concat()),
        [0, 1, 0, 0, i0, i1, e0, e1, l @ ..] if l.len() == 4 => {
            let deleting = l == [0, 0, 0, 0];
            let ext = if deleting {
                [0, 0]
            } else if [*e0, *e1] == [0, 0] {
                [*i0, *i1]
            } else {
                [*e0, *e1]
            };
            let lease = if deleting { 0 } else { life };
            Some(
                [
                    &[0, 129, 0, 0, 0, 0, 0, 1, *i0, *i1][..],
                    &ext,
                    &lease.to_be_bytes(),
                ]
                .concat(),
            )
        }
        _ => None,
    })
}

fn internet(stun: &[&Fake], router: Router, keepalive: Duration) -> Mode {
    Mode::Internet(Config {
        stun: stun.iter().map(|f| f.addr.to_string()).collect(),
        router,
        keepalive,
    })
}

fn eventually(within: Duration, f: impl Fn() -> bool) -> bool {
    let end = Instant::now() + within;
    while Instant::now() < end {
        if f() {
            return true;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    f()
}

/// The NAT-PMP mapping requests a gateway saw: (internal port, external port, lifetime).
fn map_requests(g: &Fake) -> Vec<(u16, u16, u32)> {
    g.seen()
        .iter()
        .filter(|d| d.len() == 12 && d[1] == 1)
        .map(|d| {
            (
                u16::from_be_bytes([d[4], d[5]]),
                u16::from_be_bytes([d[6], d[7]]),
                u32::from_be_bytes([d[8], d[9], d[10], d[11]]),
            )
        })
        .collect()
}

#[test]
fn a_guest_learns_its_address_from_stun_and_follows_it() {
    let seen = Arc::new(Mutex::new(at("198.51.100.7:40001")));
    let s = stun_server(seen.clone());
    let mut ep = Endpoint::bind(
        None,
        internet(&[&s], Router::Skip, Duration::from_millis(200)),
    )
    .unwrap();
    assert_eq!(ep.outside(), None);
    let o = ep.discover(Role::Guest).unwrap();
    assert_eq!(
        o,
        Outside {
            addr: at("198.51.100.7:40001"),
            symmetric: false,
            forwarded: false
        }
    );
    assert_eq!(ep.outside(), Some(o));
    // the keepalive asks again and sees the router's new mapping
    *seen.lock().unwrap() = at("198.51.100.7:40999");
    assert!(eventually(Duration::from_secs(3), || ep
        .outside()
        .unwrap()
        .addr
        == at("198.51.100.7:40999")));
    let asked = s.seen().len();
    assert!(eventually(Duration::from_secs(2), || s.seen().len() > asked + 1));
}

#[test]
fn servers_that_disagree_mean_a_router_that_maps_per_destination() {
    let a = stun_server(Arc::new(Mutex::new(at("198.51.100.7:40001"))));
    let b = stun_server(Arc::new(Mutex::new(at("198.51.100.7:40002"))));
    let mut ep = Endpoint::bind(
        None,
        internet(&[&a, &b], Router::Skip, Duration::from_secs(5)),
    )
    .unwrap();
    let o = ep.discover(Role::Guest).unwrap();
    assert_eq!(
        o,
        Outside {
            addr: at("198.51.100.7:40001"),
            symmetric: true,
            forwarded: false
        }
    );
}

#[test]
fn no_answer_is_an_error() {
    let silent = Fake::start(|_| None);
    let mut ep = Endpoint::bind(
        None,
        internet(&[&silent], Router::Skip, Duration::from_secs(5)),
    )
    .unwrap();
    let t = Instant::now();
    assert_eq!(ep.discover(Role::Guest), Err(Error::NoAnswer));
    assert!(t.elapsed() >= Duration::from_secs(7), "{:?}", t.elapsed());
    // the retries: at once, then after 0.5, 1.5 and 3.5 s
    assert_eq!(silent.seen().len(), 4);
    let mut ep = Endpoint::bind(
        None,
        Mode::Internet(Config {
            stun: vec!["no port".into()],
            router: Router::Skip,
            keepalive: Duration::from_secs(5),
        }),
    )
    .unwrap();
    assert_eq!(ep.discover(Role::Guest), Err(Error::NoAnswer));
}

#[test]
fn a_host_uses_the_port_its_router_forwards_renews_it_and_gives_it_back() {
    let ip = Ipv4Addr::new(203, 0, 113, 9);
    let s = stun_server(Arc::new(Mutex::new(SocketAddrV4::new(ip, 61000))));
    let gw = natpmp_gateway(ip, 10);
    let mut ep = Endpoint::bind(
        None,
        internet(
            &[&s],
            Router::Test {
                natpmp: Some(gw.addr),
                upnp: None,
            },
            Duration::from_secs(5),
        ),
    )
    .unwrap();
    let port = ep.port();
    let o = ep.discover(Role::Host).unwrap();
    assert_eq!(
        o,
        Outside {
            addr: SocketAddrV4::new(ip, port),
            symmetric: false,
            forwarded: true
        }
    );
    let released = ep.release();
    assert_eq!(released.port, port);
    let m = released.mapping.expect("the mapping");
    assert_eq!(
        (m.external(), m.how()),
        (SocketAddrV4::new(ip, port), "NAT-PMP")
    );
    assert_eq!(map_requests(&gw), [(port, port, 3600)]);
    // renewed at half the 10 s granted
    assert!(eventually(Duration::from_secs(7), || map_requests(&gw)
        .len()
        == 2));
    drop(m);
    assert_eq!(map_requests(&gw).last(), Some(&(port, 0, 0)));
}

#[test]
fn a_router_behind_another_router_is_not_used() {
    let s = stun_server(Arc::new(Mutex::new(at("203.0.113.9:61000"))));
    let gw = natpmp_gateway(Ipv4Addr::new(192, 0, 2, 1), 3600);
    let mut ep = Endpoint::bind(
        None,
        internet(
            &[&s],
            Router::Test {
                natpmp: Some(gw.addr),
                upnp: None,
            },
            Duration::from_secs(5),
        ),
    )
    .unwrap();
    let port = ep.port();
    let o = ep.discover(Role::Host).unwrap();
    assert_eq!(
        o,
        Outside {
            addr: at("203.0.113.9:61000"),
            symmetric: false,
            forwarded: false
        }
    );
    assert_eq!(map_requests(&gw), [(port, port, 3600), (port, 0, 0)]);
    assert!(ep.release().mapping.is_none());
}

#[test]
fn a_guest_asks_no_router() {
    let s = stun_server(Arc::new(Mutex::new(at("203.0.113.9:61000"))));
    let gw = natpmp_gateway(Ipv4Addr::new(203, 0, 113, 9), 3600);
    let mut ep = Endpoint::bind(
        None,
        internet(
            &[&s],
            Router::Test {
                natpmp: Some(gw.addr),
                upnp: None,
            },
            Duration::from_secs(5),
        ),
    )
    .unwrap();
    assert!(!ep.discover(Role::Guest).unwrap().forwarded);
    assert!(gw.seen().is_empty());
}

#[test]
fn loopback_is_localhost_and_asks_nobody() {
    let mut ep = Endpoint::loopback(None).unwrap();
    assert!(ep.is_loopback());
    for role in [Role::Host, Role::Guest] {
        let o = ep.discover(role).unwrap();
        assert_eq!(
            o,
            Outside {
                addr: SocketAddrV4::new(Ipv4Addr::LOCALHOST, ep.port()),
                symmetric: false,
                forwarded: false
            }
        );
    }
}

#[test]
fn the_punch_reaches_the_target() {
    let ep = Endpoint::loopback(None).unwrap();
    let target = UdpSocket::bind("127.0.0.1:0").unwrap();
    target
        .set_read_timeout(Some(Duration::from_millis(100)))
        .unwrap();
    let sent = ep.punch(&[target.local_addr().unwrap()], Duration::from_millis(600));
    // a busy runner's sleep can overshoot enough to fit one send fewer into the 600 ms
    assert!((2..=3).contains(&sent), "{sent}");
    let mut buf = [0u8; 64];
    let mut got = 0;
    while let Ok((n, from)) = target.recv_from(&mut buf) {
        assert_eq!(from, SocketAddr::from((Ipv4Addr::LOCALHOST, ep.port())));
        assert!(n > 0);
        got += 1;
    }
    assert_eq!(got, sent);
}

#[test]
fn a_released_port_can_be_bound_again() {
    let ep = Endpoint::loopback(None).unwrap();
    let port = ep.port();
    assert!(UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).is_err());
    let r = ep.release();
    assert_eq!(r.port, port);
    UdpSocket::bind((Ipv4Addr::LOCALHOST, port)).unwrap();

    // with the keepalive running
    let s = stun_server(Arc::new(Mutex::new(at("198.51.100.7:40001"))));
    let mut ep = Endpoint::bind(
        None,
        internet(&[&s], Router::Skip, Duration::from_millis(50)),
    )
    .unwrap();
    let port = ep.port();
    ep.discover(Role::Guest).unwrap();
    std::thread::sleep(Duration::from_millis(200));
    drop(ep.release());
    UdpSocket::bind((Ipv4Addr::UNSPECIFIED, port)).unwrap();
    // and a port given
    let ep = Endpoint::bind(
        Some(port),
        internet(&[&s], Router::Skip, Duration::from_secs(5)),
    )
    .unwrap();
    assert_eq!(ep.port(), port);
}

#[test]
fn the_api_can_move_to_a_worker_thread() {
    fn owned<T: Send + 'static>() {}
    owned::<Endpoint>();
    owned::<lobby_net::Released>();
    owned::<lobby_net::Running>();
    owned::<lobby_net::Ended>();
    owned::<lobby_net::HostLaunch>();
    owned::<lobby_net::GuestLaunch>();
    owned::<lobby_net::BtmVersion>();
    owned::<Error>();
    // as an app does: discover on another thread and get the endpoint back
    let ep = Endpoint::loopback(None).unwrap();
    let (ep, o) = std::thread::spawn(move || {
        let mut ep = ep;
        let o = ep.discover(Role::Guest);
        (ep, o)
    })
    .join()
    .unwrap();
    assert_eq!(o.unwrap().addr.port(), ep.port());
}

#[test]
#[ignore = "asks the real STUN servers"]
fn real_stun_servers_answer() {
    let mut ep = Endpoint::bind(
        None,
        Mode::Internet(Config {
            router: Router::Skip,
            ..Config::default()
        }),
    )
    .unwrap();
    let o = ep.discover(Role::Guest).unwrap();
    println!("{o:?}");
    assert!(!o.addr.ip().is_private());
}

#[test]
#[ignore = "asks the real STUN servers and this machine's router"]
fn a_real_host() {
    let mut ep = Endpoint::bind(None, Mode::Internet(Config::default())).unwrap();
    let o = ep.discover(Role::Host).unwrap();
    let r = ep.release();
    println!("{o:?} {:?}", r.mapping);
}
