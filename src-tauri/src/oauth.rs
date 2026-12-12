//! Opening the system browser for Discord sign-in.
//!
//! The actual callback is handled by the loopback server in `auth`, so all that
//! is needed here is to hand a URL to the default browser.

pub fn open_in_browser(url: &str) -> std::io::Result<()> {
    #[cfg(target_os = "macos")]
    {
        std::process::Command::new("open").arg(url).spawn().map(|_| ())
    }
    #[cfg(target_os = "windows")]
    {
        std::process::Command::new("cmd").args(["/C", "start", "", url]).spawn().map(|_| ())
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "windows")))]
    {
        std::process::Command::new("xdg-open").arg(url).spawn().map(|_| ())
    }
}
