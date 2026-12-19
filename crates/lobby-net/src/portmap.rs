// Ported from btm netplay/src/portmap.rs.
//! Asking this machine's router to forward a UDP port (btm docs/multiplayer-implementation.md 5.9): NAT-PMP (RFC 6886) to the
//! default gateway on UDP 5351 and UPnP IGD (an SSDP search, then HTTP to the device on the local network that answered), at once.
//! The first that maps the port is kept; the attempt takes at most about 2 s. The mapping is renewed at half its lease while held
//! and deleted when dropped. The default gateway is found on Windows and Linux; elsewhere only UPnP is tried.
use btm_net::portmap as pm;
use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream, UdpSocket};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

/// The lease asked for, in seconds; the mapping is renewed at half of what was given.
const LEASE: u32 = 3600;
/// The longest the whole attempt may take.
const BUDGET: Duration = Duration::from_millis(2000);

/// Whether and where a host asks its router to forward its port.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Router {
    /// NAT-PMP to the default gateway and a UPnP search on the local network.
    Ask,
    /// No router is asked.
    Skip,
    /// Fake routers for tests, on loopback addresses only (others are ignored): a NAT-PMP gateway, and where the SSDP search goes.
    Test {
        natpmp: Option<SocketAddrV4>,
        upnp: Option<SocketAddrV4>,
    },
}

/// How a mapping was made, and what it needs to be renewed and deleted.
#[derive(Clone, Debug)]
enum Way {
    Pmp {
        gateway: SocketAddrV4,
    },
    Upnp {
        control: (Ipv4Addr, u16, String),
        service: String,
        client: Ipv4Addr,
    },
}

/// A port the router forwards to this machine. It renews the lease until dropped; dropped, the mapping is deleted (best effort,
/// blocking up to about 1 s).
pub struct PortMapping {
    external: SocketAddrV4,
    how: &'static str,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl PortMapping {
    /// The forwarded port's address outside.
    pub fn external(&self) -> SocketAddrV4 {
        self.external
    }

    /// `"NAT-PMP"` or `"UPnP"`.
    pub fn how(&self) -> &'static str {
        self.how
    }
}

impl std::fmt::Debug for PortMapping {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PortMapping")
            .field("external", &self.external)
            .field("how", &self.how)
            .finish()
    }
}

impl Drop for PortMapping {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

/// Where the attempt may go. None: no attempt at all.
pub(crate) struct Targets {
    pmp: Option<SocketAddrV4>,
    ssdp: Option<SocketAddrV4>,
    test: bool,
}

pub(crate) fn targets(router: &Router) -> Option<Targets> {
    match router {
        Router::Skip => None,
        Router::Test { natpmp, upnp } => {
            let lo = |a: &Option<SocketAddrV4>| a.filter(|a| a.ip().is_loopback() && a.port() != 0);
            Some(Targets {
                pmp: lo(natpmp),
                ssdp: lo(upnp),
                test: true,
            })
        }
        Router::Ask => {
            let gw = default_gateway().filter(|g| g.is_private());
            Some(Targets {
                pmp: gw.map(|g| SocketAddrV4::new(g, pm::NATPMP_PORT)),
                ssdp: Some(SocketAddrV4::new(pm::SSDP_ADDR.0, pm::SSDP_ADDR.1)),
                test: false,
            })
        }
    }
}

/// Asks the router to forward UDP port `port` of this machine. None when no way worked (the reasons are logged). Blocks up to about 2 s.
pub(crate) fn map(port: u16, t: Targets) -> Option<PortMapping> {
    let deadline = Instant::now() + BUDGET;
    let pmp = t.pmp.map(|g| {
        std::thread::spawn(move || {
            pmp_map(g, port, deadline).map(|(e, life)| (e, life, Way::Pmp { gateway: g }))
        })
    });
    let upnp = t.ssdp.map(|s| {
        let test = t.test;
        std::thread::spawn(move || upnp_map(s, port, deadline, test))
    });
    let mut got: Option<(SocketAddrV4, u32, Way)> = None;
    for (name, h) in [("NAT-PMP", pmp), ("UPnP", upnp)] {
        let Some(h) = h else { continue };
        match h
            .join()
            .unwrap_or_else(|_| Err("its thread failed".to_string()))
        {
            Ok(r) if got.is_none() => got = Some(r),
            // both worked: the second is not kept
            Ok((_, _, w)) => delete(&w, port),
            Err(e) => log::info!("the router did not forward the port by {name}: {e}"),
        }
    }
    let (external, life, way) = got?;
    let how = match way {
        Way::Pmp { .. } => "NAT-PMP",
        Way::Upnp { .. } => "UPnP",
    };
    log::info!(
        "the router forwards {external} to this machine's UDP port {port} ({how}, for {life} s)"
    );
    let stop = Arc::new(AtomicBool::new(false));
    let st = stop.clone();
    let thread = std::thread::Builder::new()
        .name("portmap".into())
        .spawn(move || {
            // renewed at half its lease (a lease of 0 is for good); deleted at the end
            let mut renew_at = Instant::now() + Duration::from_secs((life / 2).max(5) as u64);
            while !st.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(100));
                if life != 0 && Instant::now() >= renew_at {
                    let d = Instant::now() + BUDGET;
                    let ok = match &way {
                        Way::Pmp { gateway } => pmp_map(*gateway, port, d).is_ok(),
                        Way::Upnp {
                            control,
                            service,
                            client,
                        } => upnp_add(control, service, port, *client).is_ok(),
                    };
                    if !ok {
                        log::warn!("the router did not renew the forwarded port");
                    }
                    renew_at = Instant::now() + Duration::from_secs((life / 2).max(5) as u64);
                }
            }
            delete(&way, port);
            log::info!("the forwarded port was given back to the router");
        })
        .ok();
    Some(PortMapping {
        external,
        how,
        stop,
        thread,
    })
}

fn delete(w: &Way, port: u16) {
    match w {
        Way::Pmp { gateway } => {
            if let Ok(s) = UdpSocket::bind(bind_for(*gateway.ip())) {
                let _ = s.send_to(&pm::pmp_map_request(port, 0, 0), gateway);
                let _ = s.set_read_timeout(Some(Duration::from_millis(250)));
                let mut b = [0u8; 32];
                let _ = s.recv_from(&mut b);
            }
        }
        Way::Upnp {
            control, service, ..
        } => {
            let _ = soap(
                control,
                service,
                "DeletePortMapping",
                &pm::delete_mapping_args(port),
            );
        }
    }
}

fn bind_for(ip: Ipv4Addr) -> (Ipv4Addr, u16) {
    (
        if ip.is_loopback() {
            Ipv4Addr::LOCALHOST
        } else {
            Ipv4Addr::UNSPECIFIED
        },
        0,
    )
}

/// A gateway's answer: an address and a lifetime, or why it refused.
type Granted = Result<(SocketAddrV4, u32), String>;

/// NAT-PMP: the external address, then the mapping; each request sent again after 250 ms, then 500 ms (RFC 6886 doubles from 250).
fn pmp_map(gw: SocketAddrV4, port: u16, deadline: Instant) -> Result<(SocketAddrV4, u32), String> {
    let s = UdpSocket::bind(bind_for(*gw.ip())).map_err(|e| e.to_string())?;
    let ask = |req: &[u8],
               want: &dyn Fn(&[u8]) -> Option<Granted>|
     -> Result<(SocketAddrV4, u32), String> {
        let mut wait = Duration::from_millis(250);
        let mut buf = [0u8; 64];
        while Instant::now() < deadline {
            let _ = s.send_to(req, gw);
            let until = (Instant::now() + wait).min(deadline);
            while let Some(left) = until
                .checked_duration_since(Instant::now())
                .filter(|d| !d.is_zero())
            {
                let _ = s.set_read_timeout(Some(left));
                match s.recv_from(&mut buf) {
                    Ok((n, from)) if from == SocketAddr::V4(gw) => {
                        if let Some(r) = want(&buf[..n]) {
                            return r;
                        }
                    }
                    Ok(_) => {}
                    Err(_) => break,
                }
            }
            wait *= 2;
        }
        Err("the gateway did not answer".to_string())
    };
    let ip = ask(
        &pm::pmp_address_request(),
        &|d| match pm::pmp_address_reply(d) {
            Ok(ip) => Some(Ok((SocketAddrV4::new(ip, 0), 0))),
            Err(pm::PmpError::Refused(c)) => Some(Err(format!("the gateway refused (result {c})"))),
            Err(_) => None,
        },
    )?
    .0;
    let (ext, life) = ask(
        &pm::pmp_map_request(port, port, LEASE),
        &|d| match pm::pmp_map_reply(d, port) {
            Ok((p, l)) => Some(Ok((SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, p), l))),
            Err(pm::PmpError::Refused(c)) => Some(Err(format!("the gateway refused (result {c})"))),
            Err(_) => None,
        },
    )?;
    if ip.ip().is_unspecified() || ext.port() == 0 {
        return Err("the gateway gave no address".to_string());
    }
    Ok((SocketAddrV4::new(*ip.ip(), ext.port()), life))
}

/// UPnP: the SSDP search, the description of the device that answered first, its external address, the mapping.
fn upnp_map(
    ssdp: SocketAddrV4,
    port: u16,
    deadline: Instant,
    test: bool,
) -> Result<(SocketAddrV4, u32, Way), String> {
    let s = UdpSocket::bind(bind_for(*ssdp.ip())).map_err(|e| e.to_string())?;
    if !test {
        let _ = s.set_multicast_ttl_v4(2);
    }
    let q = pm::ssdp_search();
    let search_end = (Instant::now() + Duration::from_millis(900)).min(deadline);
    let mut sent = 0;
    let mut buf = [0u8; 2048];
    let mut location = None;
    while location.is_none() && Instant::now() < search_end {
        if sent < 2 {
            let _ = s.send_to(q.as_bytes(), ssdp);
            sent += 1;
        }
        let _ = s.set_read_timeout(Some(Duration::from_millis(300)));
        if let Ok((n, SocketAddr::V4(from))) = s.recv_from(&mut buf)
            && let Some(url) = pm::ssdp_location(&buf[..n]).and_then(|l| pm::parse_url(&l))
        {
            // only a device on the local network, at the address it answered from
            let local = if test {
                url.0.is_loopback()
            } else {
                url.0.is_private() || url.0.is_link_local()
            };
            if local && url.0 == *from.ip() {
                location = Some(url);
            }
        }
    }
    let (host, hport, path) = location.ok_or("no gateway device answered the search")?;
    let left = deadline
        .checked_duration_since(Instant::now())
        .unwrap_or(Duration::from_millis(1));
    let (code, desc, _) = http(
        host,
        hport,
        &format!("GET {path} HTTP/1.1\r\nHOST: {host}:{hport}\r\nConnection: close\r\n\r\n"),
        left,
    )?;
    if code != 200 {
        return Err(format!("its description was refused (HTTP {code})"));
    }
    let (ctl, service) =
        pm::control_url(&desc).ok_or("the device has no service that maps a port")?;
    let control = if ctl.starts_with("http://") {
        pm::parse_url(&ctl)
            .filter(|c| c.0 == host)
            .ok_or("its control address is another machine")?
    } else {
        (
            host,
            hport,
            if ctl.starts_with('/') {
                ctl
            } else {
                format!("/{ctl}")
            },
        )
    };
    let (code, body, client) = soap(&control, &service, "GetExternalIPAddress", &[])?;
    let ext: Ipv4Addr = if code == 200 {
        pm::soap_value(&body, "NewExternalIPAddress").and_then(|v| v.parse().ok())
    } else {
        None
    }
    .ok_or("it gave no external address")?;
    if ext.is_unspecified() {
        return Err("it gave no external address".to_string());
    }
    let life = upnp_add(&control, &service, port, client)?;
    Ok((
        SocketAddrV4::new(ext, port),
        life,
        Way::Upnp {
            control,
            service,
            client,
        },
    ))
}

/// `AddPortMapping` of `port` (the same port outside) to `client`; a router that takes only a lease for good is asked again with one.
fn upnp_add(
    control: &(Ipv4Addr, u16, String),
    service: &str,
    port: u16,
    client: Ipv4Addr,
) -> Result<u32, String> {
    for lease in [LEASE, 0] {
        let (code, body, _) = soap(
            control,
            service,
            "AddPortMapping",
            &pm::add_mapping_args(port, client, lease),
        )?;
        if code == 200 {
            return Ok(lease);
        }
        match pm::soap_error(&body) {
            Some(725) => continue,
            Some(e) => return Err(format!("it refused the mapping (UPnP error {e})")),
            None => return Err(format!("it refused the mapping (HTTP {code})")),
        }
    }
    Err("it refused the mapping".to_string())
}

/// A SOAP action: the status, the body, and this machine's address as the device sees it (the client of a mapping).
fn soap(
    control: &(Ipv4Addr, u16, String),
    service: &str,
    action: &str,
    args: &[(&str, String)],
) -> Result<(u16, String, Ipv4Addr), String> {
    let (host, port, path) = control;
    let body = pm::soap_body(service, action, args);
    let req = format!(
        "POST {path} HTTP/1.1\r\nHOST: {host}:{port}\r\nCONTENT-TYPE: text/xml; charset=\"utf-8\"\r\nSOAPACTION: \"{service}#{action}\"\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
        body.len()
    );
    http(*host, *port, &req, Duration::from_millis(1000))
}

fn http(
    host: Ipv4Addr,
    port: u16,
    req: &str,
    timeout: Duration,
) -> Result<(u16, String, Ipv4Addr), String> {
    let timeout = timeout.max(Duration::from_millis(100));
    let mut c = TcpStream::connect_timeout(&SocketAddr::V4(SocketAddrV4::new(host, port)), timeout)
        .map_err(|e| e.to_string())?;
    let me = match c.local_addr() {
        Ok(SocketAddr::V4(a)) => *a.ip(),
        _ => return Err("not an IPv4 connection".to_string()),
    };
    c.set_read_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    c.set_write_timeout(Some(timeout))
        .map_err(|e| e.to_string())?;
    c.write_all(req.as_bytes()).map_err(|e| e.to_string())?;
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    while out.len() < pm::MAX_HTTP {
        match c.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => out.extend_from_slice(&buf[..n.min(pm::MAX_HTTP - out.len())]),
            Err(_) => break,
        }
    }
    let (code, body) = pm::http_reply(&out).ok_or("not an HTTP reply")?;
    Ok((code, body, me))
}

// ---- the default gateway ----------------------------------------------------------------------------------------------------------

#[cfg(windows)]
fn default_gateway() -> Option<Ipv4Addr> {
    #[repr(C)]
    struct Row([u32; 14]);
    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetBestRoute(dest: u32, source: u32, row: *mut Row) -> u32;
    }
    // the route to an address of the documentation range: nothing is sent
    let dest = u32::from_ne_bytes([192, 0, 2, 1]);
    let mut row = Row([0; 14]);
    if unsafe { GetBestRoute(dest, 0, &mut row) } != 0 {
        return None;
    }
    let g = Ipv4Addr::from(row.0[3].to_ne_bytes());
    (!g.is_unspecified()).then_some(g)
}

#[cfg(target_os = "linux")]
fn default_gateway() -> Option<Ipv4Addr> {
    let t = std::fs::read_to_string("/proc/net/route").ok()?;
    for l in t.lines().skip(1) {
        let f: Vec<&str> = l.split_whitespace().collect();
        if f.len() > 3 && f[1] == "00000000" {
            let g = u32::from_str_radix(f[2], 16).ok()?;
            let ip = Ipv4Addr::from(g.to_le_bytes());
            if !ip.is_unspecified() {
                return Some(ip);
            }
        }
    }
    None
}

#[cfg(not(any(windows, target_os = "linux")))]
fn default_gateway() -> Option<Ipv4Addr> {
    None
}
