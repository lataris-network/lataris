//! Handing an address to the system's browser. Only addresses that [`links::allowed`] passes are
//! opened, and the address is an argument of the opener, never part of a shell line.

use std::process::{Command, Stdio};

use crate::links;

/// The program and arguments that open `url` on this system.
fn opener(url: &str) -> (&'static str, Vec<String>) {
    if cfg!(target_os = "macos") {
        ("open", vec![url.to_owned()])
    } else if cfg!(windows) {
        // No `cmd /c start`: its parser reads `&` and `^` in an address. `rundll32` does not.
        (
            "rundll32",
            vec!["url.dll,FileProtocolHandler".to_owned(), url.to_owned()],
        )
    } else {
        ("xdg-open", vec![url.to_owned()])
    }
}

/// Open `url` in the default browser. Nothing waits for the browser.
pub fn url(url: &str) -> Result<(), String> {
    if !links::allowed(url) {
        return Err("that address is not one the app opens".to_owned());
    }
    let (program, args) = opener(url);
    Command::new(program)
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .map(|mut child| {
            // Reaped in the background so the opener never stays a zombie.
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        })
        .map_err(|e| format!("cannot open the browser ({program}): {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_address_is_one_argument_of_the_opener() {
        let (program, args) = opener("https://lataris.com/faq?a=1&b=2");
        assert!(!program.is_empty());
        assert_eq!(
            args.last().map(String::as_str),
            Some("https://lataris.com/faq?a=1&b=2")
        );
        assert!(!program.contains("cmd"));
    }

    #[test]
    fn an_address_outside_the_fixed_sites_is_never_run() {
        assert!(url("https://evil.example/").is_err());
        assert!(url("file:///etc/passwd").is_err());
        assert!(url("https://lataris.com/a b").is_err());
    }
}
