//! The mods' files, over HTTP on this machine: the lobby takes them from there with
//! `BTM_LOBBY_NET=loopback`.

use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{Ipv4Addr, TcpListener, TcpStream};
use std::sync::Arc;
use std::time::Duration;

use crate::mods::MODS;

/// Fixed, because the published mods name it.
const PORT: u16 = 7778;

pub fn base() -> String {
    format!("http://127.0.0.1:{PORT}")
}

pub fn listen() -> Result<TcpListener, String> {
    TcpListener::bind((Ipv4Addr::LOCALHOST, PORT))
        .map_err(|e| format!("can't serve mods on port {PORT}: {e}. Is another seed running?"))
}

pub fn serve(listener: TcpListener) {
    let versions = MODS
        .iter()
        .flat_map(|m| m.versions.iter().map(move |v| (m, *v)));
    let files: HashMap<String, Vec<u8>> = versions.flat_map(|(m, v)| m.files(v)).collect();
    let files = Arc::new(files);
    std::thread::spawn(move || {
        for conn in listener.incoming().flatten() {
            let files = files.clone();
            std::thread::spawn(move || answer(conn, &files));
        }
    });
}

fn answer(mut conn: TcpStream, files: &HashMap<String, Vec<u8>>) -> std::io::Result<()> {
    conn.set_read_timeout(Some(Duration::from_secs(10)))?;
    let mut lines = BufReader::new(conn.try_clone()?).lines();
    let first = lines.next().transpose()?.unwrap_or_default();
    // closing with a part of the request unread would reset the connection
    for line in lines {
        if line?.is_empty() {
            break;
        }
    }
    let path = first.split(' ').nth(1).unwrap_or_default();
    let (status, body) = match files.get(path) {
        Some(body) => ("200 OK", body.as_slice()),
        None => ("404 Not Found", &[][..]),
    };
    write!(
        conn,
        "HTTP/1.1 {status}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
        body.len()
    )?;
    conn.write_all(body)
}
