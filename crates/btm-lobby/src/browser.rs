//! Opening a web address in the player's browser.

use std::process::{Command, Stdio};

use url::Url;

fn opener(url: &Url) -> Command {
    let mut command;
    if cfg!(windows) {
        // no shell, which would read some of an address's characters as its own
        command = Command::new("rundll32");
        command.arg("url.dll,FileProtocolHandler");
    } else if cfg!(target_os = "macos") {
        command = Command::new("open");
    } else {
        command = Command::new("xdg-open");
    }
    command.arg(url.as_str());
    command
}

/// Opens an `http` or `https` address; the error says why it couldn't.
pub fn open(url: &Url) -> Result<(), String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("not a web address".into());
    }
    let mut child = opener(url)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map_err(|e| e.to_string())?;
    // some openers stay until the browser closes, and only a wait clears up after them
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_web_addresses_reach_the_opener() {
        for bad in [
            "file:///etc/passwd",
            "javascript:alert(1)",
            "ssh://a.example",
        ] {
            assert!(open(&Url::parse(bad).unwrap()).is_err(), "{bad}");
        }
        let url = Url::parse("https://a.example/\"&calc|x\" y").unwrap();
        let command = opener(&url);
        let last = command.get_args().last().unwrap().to_str().unwrap();
        assert_eq!(last, "https://a.example/%22&calc|x%22%20y");
    }
}
