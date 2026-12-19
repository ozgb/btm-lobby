// Ported from btm netplay/src/lib.rs (`stun_probe_at`).
use btm_net::stun;
use std::net::{SocketAddr, SocketAddrV4, ToSocketAddrs, UdpSocket};
use std::time::{Duration, Instant};

pub(crate) fn random<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    getrandom::fill(&mut b).expect("the system's random source");
    b
}

/// Asks each server what address the socket has from outside: each server's address and answer, in the servers' order. A server
/// whose name has no IPv4 address is left out. The requests go out at once and again after 0.5, 1.5 and 3.5 s; the wait ends 1 s
/// after the first answer, when every server has answered, or after 7.5 s. Blocks.
pub(crate) fn probe(
    sock: &UdpSocket,
    servers: &[String],
) -> std::io::Result<Vec<(SocketAddr, Option<SocketAddrV4>)>> {
    let mut targets: Vec<(SocketAddr, stun::Txid)> = Vec::new();
    for s in servers {
        match s
            .to_socket_addrs()
            .ok()
            .and_then(|mut it| it.find(|a| a.is_ipv4()))
        {
            Some(a) => targets.push((a, random::<12>())),
            None => log::warn!("no IPv4 address for the STUN server {s}"),
        }
    }
    let mut got: Vec<Option<SocketAddrV4>> = vec![None; targets.len()];
    if targets.is_empty() {
        return Ok(Vec::new());
    }
    let start = Instant::now();
    let mut sends = [0u64, 500, 1500, 3500].into_iter().peekable();
    let mut first: Option<Instant> = None;
    sock.set_read_timeout(Some(Duration::from_millis(50)))?;
    let mut buf = [0u8; 2048];
    loop {
        let t = start.elapsed().as_millis() as u64;
        if sends.peek().is_some_and(|at| *at <= t) {
            sends.next();
            for (i, (addr, txid)) in targets.iter().enumerate() {
                if got[i].is_none() {
                    let _ = sock.send_to(&stun::request(txid), addr);
                }
            }
        }
        if t > 7500
            || got.iter().all(|g| g.is_some())
            || first.is_some_and(|f| f.elapsed() > Duration::from_secs(1))
        {
            break;
        }
        if let Ok((n, from)) = sock.recv_from(&mut buf) {
            // only an answer of a server that was asked, to the request it was sent
            if let Some(i) = targets.iter().position(|(a, _)| *a == from)
                && let Some(addr) = stun::response(&targets[i].1, &buf[..n])
            {
                got[i].get_or_insert(addr);
                first.get_or_insert_with(Instant::now);
            }
        }
    }
    Ok(targets.iter().map(|(a, _)| *a).zip(got).collect())
}
