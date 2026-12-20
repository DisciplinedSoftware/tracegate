//! Starting at login, hidden in the tray: the app's "Start at login" switch. It is this user's alone
//! and needs no administrator:
//! - Linux: an XDG autostart entry, `~/.config/autostart/tracegate.desktop` (the one `install.sh
//!   --autostart` writes);
//! - macOS: a LaunchAgent, `~/Library/LaunchAgents/io.github.disciplinedsoftware.tracegate.plist`;
//! - Windows: the value `Tracegate` under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run`.
//!
//! The command is the app as it runs now (its program and options) with `--hidden`.

use std::path::{Path, PathBuf};

/// The command that starts the app at login: this program, the options it was given (but
/// `--hidden`), and `--hidden`.
pub fn command() -> Vec<String> {
    let program = std::env::current_exe().map(|p| p.display().to_string()).unwrap_or_else(|_| "tracegate-app".into());
    let mut command = vec![program];
    command.extend(std::env::args().skip(1).filter(|a| a != "--hidden"));
    command.push("--hidden".into());
    command
}

/// Where this user's login entries are kept. `None` folders: where the platform keeps none of them.
#[derive(Clone, Debug)]
pub struct Places {
    /// Linux: `$XDG_CONFIG_HOME` (or `~/.config`).
    pub config: Option<PathBuf>,
    /// macOS: the home folder.
    pub home: Option<PathBuf>,
}

impl Places {
    pub fn of_this_user() -> Places {
        let env = |name: &str| std::env::var_os(name).filter(|v| !v.is_empty()).map(PathBuf::from);
        let home = env("HOME");
        Places { config: env("XDG_CONFIG_HOME").or_else(|| home.as_ref().map(|h| h.join(".config"))), home }
    }

    fn autostart(&self) -> Option<PathBuf> {
        self.config.as_ref().map(|c| c.join("autostart/tracegate.desktop"))
    }

    fn launch_agent(&self) -> Option<PathBuf> {
        self.home.as_ref().map(|h| h.join("Library/LaunchAgents/io.github.disciplinedsoftware.tracegate.plist"))
    }
}

/// Whether the app starts at login.
pub fn enabled(places: &Places) -> bool {
    if cfg!(windows) {
        return windows::get().is_some();
    }
    let entry = if cfg!(target_os = "macos") { places.launch_agent() } else { places.autostart() };
    entry.is_some_and(|e| e.exists())
}

/// Turns starting at login on (with `command`) or off.
pub fn set(places: &Places, on: bool, command: &[String]) -> std::io::Result<()> {
    if cfg!(windows) {
        return if on { windows::put(&windows_command(command)) } else { windows::delete() };
    }
    let (entry, text) = if cfg!(target_os = "macos") {
        (places.launch_agent(), launch_agent(command))
    } else {
        (places.autostart(), autostart_entry(command))
    };
    let entry = entry.ok_or_else(|| std::io::Error::other("no home folder: nowhere to keep a login entry"))?;
    if on {
        std::fs::create_dir_all(entry.parent().unwrap_or(Path::new(".")))?;
        std::fs::write(&entry, text)
    } else {
        match std::fs::remove_file(&entry) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(e),
            _ => Ok(()),
        }
    }
}

/// Linux: an XDG autostart entry.
pub fn autostart_entry(command: &[String]) -> String {
    let exec = command.iter().map(|a| desktop_quote(a)).collect::<Vec<_>>().join(" ");
    format!(
        "[Desktop Entry]\nType=Application\nName=Tracegate\nComment=Tracegate, in the tray\nExec={exec}\nIcon=tracegate\nTerminal=false\nX-GNOME-Autostart-enabled=true\n"
    )
}

/// An argument of a desktop entry's `Exec`, quoted as the Desktop Entry Specification says.
fn desktop_quote(arg: &str) -> String {
    if !arg.is_empty() && arg.chars().all(|c| c.is_ascii_alphanumeric() || "-_./:=,@+".contains(c)) {
        return arg.to_string();
    }
    let mut quoted = String::from("\"");
    for c in arg.chars() {
        match c {
            '"' | '`' | '$' | '\\' => {
                quoted.push('\\');
                quoted.push(c);
            }
            // A field code: %% is a %.
            '%' => quoted.push_str("%%"),
            _ => quoted.push(c),
        }
    }
    quoted.push('"');
    quoted
}

/// macOS: a LaunchAgent that starts the app when this user logs in (and not again when it quits).
pub fn launch_agent(command: &[String]) -> String {
    let escape = |s: &str| s.replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    let arguments: String = command.iter().map(|a| format!("    <string>{}</string>\n", escape(a))).collect();
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>Label</key>
  <string>io.github.disciplinedsoftware.tracegate</string>
  <key>ProgramArguments</key>
  <array>
{arguments}  </array>
  <key>RunAtLoad</key>
  <true/>
  <key>ProcessType</key>
  <string>Interactive</string>
</dict>
</plist>
"#
    )
}

/// Windows: the command line of the `Run` value (each argument quoted as programs there read them).
pub fn windows_command(command: &[String]) -> String {
    command
        .iter()
        .map(|a| {
            if !a.is_empty() && !a.contains([' ', '\t', '"']) {
                return a.clone();
            }
            let mut quoted = String::from("\"");
            let mut backslashes = 0;
            for c in a.chars() {
                match c {
                    '\\' => backslashes += 1,
                    '"' => {
                        quoted.push_str(&"\\".repeat(backslashes * 2 + 1));
                        quoted.push('"');
                        backslashes = 0;
                    }
                    _ => {
                        quoted.push_str(&"\\".repeat(backslashes));
                        quoted.push(c);
                        backslashes = 0;
                    }
                }
            }
            quoted.push_str(&"\\".repeat(backslashes * 2));
            quoted.push('"');
            quoted
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(windows)]
mod windows {
    use windows_sys::Win32::Foundation::ERROR_SUCCESS;
    use windows_sys::Win32::System::Registry::{
        HKEY, HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE, REG_SZ, RegCloseKey, RegDeleteValueW, RegOpenKeyExW,
        RegQueryValueExW, RegSetValueExW,
    };

    const RUN: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Run";
    const NAME: &str = "Tracegate";

    fn wide(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn open(access: u32) -> Option<HKEY> {
        let mut key: HKEY = std::ptr::null_mut();
        // SAFETY: the strings end with a 0 and outlive the call; `key` receives the handle.
        let done = unsafe { RegOpenKeyExW(HKEY_CURRENT_USER, wide(RUN).as_ptr(), 0, access, &mut key) };
        (done == ERROR_SUCCESS).then_some(key)
    }

    pub fn get() -> Option<String> {
        let key = open(KEY_QUERY_VALUE)?;
        let mut buffer = vec![0u16; 4096];
        let mut size = (buffer.len() * 2) as u32;
        let mut kind = 0u32;
        // SAFETY: `buffer` holds `size` bytes; the handle is closed below.
        let done = unsafe {
            RegQueryValueExW(key, wide(NAME).as_ptr(), std::ptr::null(), &mut kind, buffer.as_mut_ptr().cast(), &mut size)
        };
        // SAFETY: the handle came from RegOpenKeyExW.
        unsafe { RegCloseKey(key) };
        if done != ERROR_SUCCESS || kind != REG_SZ {
            return None;
        }
        let units = (size as usize / 2).min(buffer.len());
        Some(String::from_utf16_lossy(&buffer[..units]).trim_end_matches('\0').to_string())
    }

    pub fn put(command: &str) -> std::io::Result<()> {
        let key = open(KEY_SET_VALUE).ok_or_else(|| std::io::Error::other("cannot open the Run key of this user"))?;
        let value = wide(command);
        // SAFETY: `value` is a 0-ended UTF-16 string of the given byte length.
        let done =
            unsafe { RegSetValueExW(key, wide(NAME).as_ptr(), 0, REG_SZ, value.as_ptr().cast(), (value.len() * 2) as u32) };
        // SAFETY: the handle came from RegOpenKeyExW.
        unsafe { RegCloseKey(key) };
        if done == ERROR_SUCCESS { Ok(()) } else { Err(std::io::Error::from_raw_os_error(done as i32)) }
    }

    pub fn delete() -> std::io::Result<()> {
        let Some(key) = open(KEY_SET_VALUE) else { return Ok(()) };
        // SAFETY: the name is 0-ended; the handle is closed below.
        let done = unsafe { RegDeleteValueW(key, wide(NAME).as_ptr()) };
        // SAFETY: the handle came from RegOpenKeyExW.
        unsafe { RegCloseKey(key) };
        // Not there: nothing to remove.
        if done == ERROR_SUCCESS || done == 2 { Ok(()) } else { Err(std::io::Error::from_raw_os_error(done as i32)) }
    }
}

#[cfg(not(windows))]
mod windows {
    pub fn get() -> Option<String> {
        None
    }
    pub fn put(_command: &str) -> std::io::Result<()> {
        Err(std::io::Error::other("not Windows"))
    }
    pub fn delete() -> std::io::Result<()> {
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(not(windows))]
    fn scratch() -> Places {
        let dir = std::env::temp_dir().join(format!("tracegate-login-{}-{}", std::process::id(), line!()));
        let _ = std::fs::remove_dir_all(&dir);
        Places { config: Some(dir.join("config")), home: Some(dir.join("home")) }
    }

    #[cfg(not(windows))]
    #[test]
    fn the_switch_writes_and_removes_this_users_entry_only() {
        let places = scratch();
        let command = vec!["/opt/trace gate/tracegate-app".to_string(), "--workers".into(), "3".into(), "--hidden".into()];
        assert!(!enabled(&places));
        set(&places, true, &command).unwrap();
        assert!(enabled(&places));
        let entry = if cfg!(target_os = "macos") { places.launch_agent() } else { places.autostart() }.unwrap();
        assert!(entry.starts_with(places.config.as_ref().unwrap()) || entry.starts_with(places.home.as_ref().unwrap()));
        set(&places, false, &command).unwrap();
        assert!(!enabled(&places));
        set(&places, false, &command).unwrap();
        let _ = std::fs::remove_dir_all(places.config.unwrap().parent().unwrap());
    }

    #[test]
    fn each_platform_reads_the_command_as_given() {
        let command =
            vec!["/opt/trace gate/tracegate-app".to_string(), "--data-dir".into(), "/data/50%\"x\"".into(), "--hidden".into()];
        assert_eq!(
            autostart_entry(&command).lines().find(|l| l.starts_with("Exec=")).unwrap(),
            r#"Exec="/opt/trace gate/tracegate-app" --data-dir "/data/50%%\"x\"" --hidden"#
        );
        let plist = launch_agent(&["/Applications/Tracegate.app/Contents/MacOS/tracegate-app".into(), "a<&b".into()]);
        assert!(plist.contains("<string>/Applications/Tracegate.app/Contents/MacOS/tracegate-app</string>"), "{plist}");
        assert!(plist.contains("<string>a&lt;&amp;b</string>") && plist.contains("<key>RunAtLoad</key>"), "{plist}");
        assert_eq!(
            windows_command(&[r"C:\Program Files\Tracegate\tracegate-app.exe".into(), r#"say "hi"\"#.into(), "--hidden".into()]),
            r#""C:\Program Files\Tracegate\tracegate-app.exe" "say \"hi\"\\" --hidden"#
        );
    }
}
