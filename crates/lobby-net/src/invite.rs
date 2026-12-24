use std::net::SocketAddrV4;

use crate::endpoint::Outside;
use btm_net::invite::{Invite, SECRET};

/// The session secret: 5 random bytes, in the invite code and on the host's stdin (`--secret -`).
#[derive(Clone, PartialEq, Eq)]
pub struct Secret([u8; SECRET]);

impl Secret {
    pub fn random() -> Secret {
        Secret(crate::stun::random())
    }

    pub fn from_bytes(b: [u8; SECRET]) -> Secret {
        Secret(b)
    }

    pub fn bytes(&self) -> [u8; SECRET] {
        self.0
    }

    /// 10 lowercase hex digits, the first line of the host's stdin.
    pub fn hex(&self) -> String {
        self.0.iter().map(|b| format!("{b:02x}")).collect()
    }

    /// Reads 10 hex digits, either case.
    pub fn from_hex(s: &str) -> Option<Secret> {
        if s.len() != 2 * SECRET || !s.is_ascii() {
            return None;
        }
        let mut b = [0u8; SECRET];
        for (i, x) in b.iter_mut().enumerate() {
            *x = u8::from_str_radix(&s[2 * i..2 * i + 2], 16).ok()?;
        }
        Some(Secret(b))
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("Secret(..)")
    }
}

/// The btm invite code (`BTM-XXXX-…`) of a host at `outside` with `secret`.
pub fn invite_code(outside: &Outside, secret: &Secret) -> String {
    Invite {
        addr: *outside.addr.ip(),
        port: outside.addr.port(),
        secret: secret.0,
        symmetric: outside.symmetric,
        mapped: outside.forwarded,
    }
    .encode()
}

/// The secret in an invite code, or `None` when the code can't be read.
pub(crate) fn invite_secret(code: &str) -> Option<Secret> {
    Invite::decode(code).ok().map(|i| Secret(i.secret))
}

/// The host address an invite code names, or `None` when the code can't be read.
pub fn invite_addr(code: &str) -> Option<SocketAddrV4> {
    let invite = Invite::decode(code).ok()?;
    Some(SocketAddrV4::new(invite.addr, invite.port))
}

/// `code` with the host at `lan`, for a guest on the host's network; `None` when the code can't be read.
pub fn lan_invite(code: &str, lan: SocketAddrV4) -> Option<String> {
    let mut invite = Invite::decode(code).ok()?;
    invite.addr = *lan.ip();
    invite.port = lan.port();
    Some(invite.encode())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_code_decodes_to_what_was_put_in() {
        for (addr, symmetric, forwarded) in [
            ("203.0.113.5:4711", false, false),
            ("198.51.100.9:65535", true, false),
            ("127.0.0.1:1", false, true),
            ("192.0.2.1:50123", true, true),
        ] {
            let outside = Outside {
                addr: addr.parse::<SocketAddrV4>().unwrap(),
                symmetric,
                forwarded,
            };
            let secret = Secret::random();
            let code = invite_code(&outside, &secret);
            let inv = Invite::decode(&code).unwrap();
            assert_eq!(
                (inv.addr, inv.port),
                (*outside.addr.ip(), outside.addr.port())
            );
            assert_eq!(inv.secret, secret.bytes());
            assert_eq!((inv.symmetric, inv.mapped), (symmetric, forwarded));
            assert_eq!(invite_addr(&code), Some(outside.addr));
        }
        for bad in ["", "BTM-", "not a code", "BTM-ZZZZ-ZZZZ"] {
            assert_eq!(invite_addr(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn a_lan_invite_keeps_the_secret() {
        let outside = Outside {
            addr: "203.0.113.5:4711".parse().unwrap(),
            symmetric: false,
            forwarded: false,
        };
        let secret = Secret::random();
        let lan = "192.168.1.5:40000".parse().unwrap();
        let code = lan_invite(&invite_code(&outside, &secret), lan).unwrap();
        assert_eq!(invite_addr(&code), Some(lan));
        assert_eq!(Invite::decode(&code).unwrap().secret, secret.bytes());
        assert_eq!(lan_invite("not a code", lan), None);
    }

    #[test]
    fn the_secret_in_hex() {
        let s = Secret::from_bytes([0x01, 0xab, 0x00, 0xff, 0x5a]);
        assert_eq!(s.hex(), "01ab00ff5a");
        assert_eq!(Secret::from_hex("01AB00FF5A"), Some(s.clone()));
        assert_eq!(Secret::from_hex(&s.hex()), Some(s.clone()));
        for bad in [
            "",
            "01ab00ff5",
            "01ab00ff5a0",
            "01ab00ff5g",
            "01ab00ff5\u{e9}",
        ] {
            assert_eq!(Secret::from_hex(bad), None, "{bad:?}");
        }
        let r = Secret::random();
        assert_eq!(r.hex().len(), 10);
        assert!(
            r.hex()
                .chars()
                .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
        );
        assert_eq!(format!("{s:?}"), "Secret(..)");
    }
}
