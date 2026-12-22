use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Condvar, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use eframe::egui;
use serde::{Deserialize, Serialize};

use crate::settings::Settings;
use crate::sync::Shared;

use super::lock;

/// NetworkManager profile that holds the network picked on the frame.
const PROFILE: &str = "photo-frame-wifi";
/// Profile being tried. It becomes `PROFILE` only after it connects.
const TRIAL: &str = "photo-frame-wifi-trial";
/// Time without a connection before the slideshow mentions it.
const OFFLINE_GRACE: Duration = Duration::from_secs(45);
const POLL_ONLINE: Duration = Duration::from_secs(15);
const POLL_OFFLINE: Duration = Duration::from_secs(3);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Security {
    Open,
    Wpa,
    Wpa3,
    Unsupported,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Network {
    pub(crate) ssid: String,
    pub(crate) signal: u8,
    pub(crate) security: Security,
    pub(crate) in_use: bool,
}

#[derive(Clone, Default)]
pub(crate) struct Wifi {
    pub(crate) networks: Vec<Network>,
    pub(crate) scanning: bool,
    pub(crate) connecting: bool,
    pub(crate) online: bool,
    pub(crate) error: Option<String>,
    /// Name of the connected network. Empty on a cable.
    pub(crate) ssid: Option<String>,
    /// Offline for longer than `OFFLINE_GRACE`.
    pub(crate) offline: bool,
    /// Set when a network picked by the user connected. The UI takes it.
    pub(crate) joined: bool,
}

/// The picked network. The OS root is read-only, so NetworkManager cannot keep it.
/// The app stores it next to the settings and adds the profile again after each boot.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct Saved {
    ssid: String,
    key_mgmt: Option<String>,
    password: String,
}

type Run<'a> = &'a dyn Fn(&[&str]) -> Result<String, String>;

/// Everything a Wi-Fi thread needs to report back.
#[derive(Clone)]
pub(crate) struct Handle {
    pub(crate) ctx: egui::Context,
    pub(crate) wifi: Arc<Mutex<Wifi>>,
    pub(crate) shared: Arc<Mutex<Shared>>,
    pub(crate) wake: Arc<Condvar>,
}

impl Handle {
    fn update(&self, change: impl FnOnce(&mut Wifi)) {
        change(&mut lock(&self.wifi));
        self.ctx.request_repaint();
    }

    fn sync_now(&self) {
        {
            let mut shared = lock(&self.shared);
            shared.generation = shared.generation.wrapping_add(1);
        }
        self.wake.notify_one();
    }

    fn spawn(&self, name: &str, work: impl FnOnce(Handle) + Send + 'static) {
        let handle = self.clone();
        if let Err(err) = thread::Builder::new()
            .name(name.to_string())
            .spawn(move || work(handle))
        {
            self.update(|wifi| {
                wifi.scanning = false;
                wifi.connecting = false;
                wifi.error = Some(format!("{name} thread: {err}"));
            });
        }
    }

    /// Add the saved network, then watch the connection.
    pub(crate) fn spawn_monitor(&self) {
        self.spawn("photo-frame-wifi", |handle| handle.monitor());
    }

    fn monitor(&self) {
        let mut last_online = Instant::now();
        let mut restored = false;
        loop {
            // A connect attempt owns the profiles and drops the old network for a moment.
            if !lock(&self.wifi).connecting {
                if !restored {
                    match path().and_then(|path| restore(&nmcli, &path)) {
                        Ok(()) => restored = true,
                        // NetworkManager may still be starting, so try again.
                        Err(err) => eprintln!("wifi restore: {err}"),
                    }
                }
                match nmcli(&["-t", "-f", "TYPE,STATE", "device"]) {
                    Ok(text) => {
                        let online = is_online(&text);
                        let ssid = if online { connected_ssid() } else { None };
                        if online {
                            last_online = Instant::now();
                        }
                        let offline = !online && last_online.elapsed() >= OFFLINE_GRACE;
                        self.set_status(online, offline, ssid);
                    }
                    Err(err) => eprintln!("wifi status: {err}"),
                }
            }
            let online = lock(&self.wifi).online;
            thread::sleep(if online { POLL_ONLINE } else { POLL_OFFLINE });
        }
    }

    fn set_status(&self, online: bool, offline: bool, ssid: Option<String>) {
        let came_online = {
            let mut wifi = lock(&self.wifi);
            // A connect attempt that began during the check knows better.
            if wifi.connecting
                || (wifi.online, wifi.offline, &wifi.ssid) == (online, offline, &ssid)
            {
                return;
            }
            let came_online = online && !wifi.online;
            wifi.online = online;
            wifi.offline = offline;
            wifi.ssid = ssid;
            came_online
        };
        self.ctx.request_repaint();
        if came_online {
            self.sync_now();
        }
    }

    pub(crate) fn scan(&self) {
        {
            let mut wifi = lock(&self.wifi);
            if wifi.scanning || wifi.connecting {
                return;
            }
            wifi.scanning = true;
            wifi.error = None;
        }
        self.spawn("photo-frame-wifi-scan", |handle| {
            let result = nmcli(&[
                "-t",
                "-f",
                "IN-USE,SIGNAL,SECURITY,SSID",
                "device",
                "wifi",
                "list",
                "--rescan",
                "yes",
            ]);
            handle.update(|wifi| {
                wifi.scanning = false;
                match result {
                    Ok(text) => wifi.networks = parse_networks(&text),
                    Err(err) => wifi.error = Some(err),
                }
            });
        });
    }

    pub(crate) fn connect(&self, network: &Network, password: &str) {
        let saved = match saved_network(network, password) {
            Ok(saved) => saved,
            Err(err) => {
                self.update(|wifi| wifi.error = Some(err));
                return;
            }
        };
        {
            let mut wifi = lock(&self.wifi);
            if wifi.connecting {
                return;
            }
            wifi.connecting = true;
            wifi.joined = false;
            wifi.error = None;
        }
        self.spawn("photo-frame-wifi-connect", move |handle| {
            let result = path().and_then(|path| join(&nmcli, &path, &saved));
            let joined = result.is_ok();
            let ssid = saved.ssid;
            handle.update(|wifi| {
                wifi.connecting = false;
                match result {
                    Ok(()) => {
                        wifi.online = true;
                        wifi.offline = false;
                        wifi.ssid = Some(ssid);
                        wifi.joined = true;
                    }
                    Err(err) => wifi.error = Some(err),
                }
            });
            if joined {
                handle.sync_now();
            }
        });
    }
}

fn path() -> Result<PathBuf, String> {
    Ok(Settings::dir()?.join("wifi.toml"))
}

fn nmcli(args: &[&str]) -> Result<String, String> {
    let output = Command::new("nmcli")
        .args(args)
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .output()
        .map_err(|err| format!("nmcli: {err}"))?;
    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).into_owned())
    } else {
        Err(friendly_error(&String::from_utf8_lossy(&output.stderr)))
    }
}

fn friendly_error(stderr: &str) -> String {
    let lower = stderr.to_lowercase();
    if lower.contains("secrets were required") {
        "Could not connect. Check the password.".to_string()
    } else if lower.contains("could not be found") || lower.contains("no suitable device") {
        "Network not found. Move the frame closer to the router.".to_string()
    } else if lower.contains("timeout") || lower.contains("timed out") {
        "The network did not answer. Try again.".to_string()
    } else if lower.contains("not authorized") || lower.contains("insufficient privileges") {
        "The frame is not allowed to change Wi-Fi (polkit rule missing).".to_string()
    } else {
        let line = stderr.lines().find(|line| !line.trim().is_empty());
        line.unwrap_or("Wi-Fi failed").trim().to_string()
    }
}

fn saved_network(network: &Network, password: &str) -> Result<Saved, String> {
    let key_mgmt = match network.security {
        Security::Open => None,
        Security::Wpa => {
            let hex_key = password.len() == 64 && password.bytes().all(|b| b.is_ascii_hexdigit());
            if !(8..=63).contains(&password.len()) && !hex_key {
                return Err("The password must have 8 to 63 characters.".to_string());
            }
            Some("wpa-psk".to_string())
        }
        Security::Wpa3 => {
            if password.is_empty() {
                return Err("Type the password.".to_string());
            }
            Some("sae".to_string())
        }
        Security::Unsupported => {
            return Err("This type of network is not supported.".to_string());
        }
    };
    Ok(Saved {
        ssid: network.ssid.clone(),
        password: if key_mgmt.is_some() {
            password.to_string()
        } else {
            String::new()
        },
        key_mgmt,
    })
}

/// `save no` keeps the profile in memory, since the OS root does not survive a reboot.
fn add_profile(run: Run, name: &str, saved: &Saved) -> Result<(), String> {
    let mut args = vec![
        "connection",
        "add",
        "save",
        "no",
        "type",
        "wifi",
        "ifname",
        "*",
        "con-name",
        name,
        "ssid",
        &saved.ssid,
        // Win over a network left from the initial setup, and never stop retrying.
        "connection.autoconnect-priority",
        "10",
        "connection.autoconnect-retries",
        "0",
    ];
    if let Some(key_mgmt) = &saved.key_mgmt {
        args.extend([
            "wifi-sec.key-mgmt",
            key_mgmt,
            "wifi-sec.psk",
            &saved.password,
        ]);
    }
    run(&args).map(drop)
}

/// The previous network is forgotten only after the new one connects.
fn join(run: Run, path: &Path, saved: &Saved) -> Result<(), String> {
    // Left over if the app died during an attempt. Usually missing, so the error is expected.
    let _ = run(&["connection", "delete", "id", TRIAL]);
    add_profile(run, TRIAL, saved)?;
    if let Err(err) = run(&["--wait", "45", "connection", "up", "id", TRIAL]) {
        let _ = run(&["connection", "delete", "id", TRIAL]);
        return Err(err);
    }
    store(path, saved).map_err(|err| format!("Connected, but could not save: {err}"))?;
    let _ = run(&["connection", "delete", "id", PROFILE]);
    run(&[
        "connection",
        "modify",
        "--temporary",
        "id",
        TRIAL,
        "connection.id",
        PROFILE,
    ])
    .map(drop)
}

/// An app restart finds the profile still loaded. A reboot does not.
fn restore(run: Run, path: &Path) -> Result<(), String> {
    let Some(saved) = load(path)? else {
        return Ok(());
    };
    let names = run(&["-t", "-f", "NAME", "connection", "show"])?;
    if names.lines().any(|name| matches!(name, PROFILE | TRIAL)) {
        return Ok(());
    }
    add_profile(run, PROFILE, &saved)
}

fn load(path: &Path) -> Result<Option<Saved>, String> {
    match fs::read_to_string(path) {
        // The parser error quotes the file, which holds the password. Keep it out of the log.
        Ok(text) => toml::from_str(&text)
            .map(Some)
            .map_err(|_| "wifi.toml is not valid".to_string()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(err.to_string()),
    }
}

/// Readable by the owner only. The rename leaves the old or the new file after a power cut.
fn store(path: &Path, saved: &Saved) -> Result<(), String> {
    let text = toml::to_string_pretty(saved).map_err(|err| err.to_string())?;
    let tmp = path.with_extension("toml.tmp");
    let write = || -> io::Result<()> {
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent)?;
        }
        match fs::remove_file(&tmp) {
            Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(err),
            _ => {}
        }
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        file.write_all(text.as_bytes())?;
        file.sync_all()?;
        fs::rename(&tmp, path)
    };
    write().map_err(|err| err.to_string())
}

fn connected_ssid() -> Option<String> {
    let text = nmcli(&[
        "-t",
        "-f",
        "IN-USE,SIGNAL,SECURITY,SSID",
        "device",
        "wifi",
        "list",
        "--rescan",
        "no",
    ])
    .ok()?;
    parse_networks(&text)
        .into_iter()
        .find(|network| network.in_use)
        .map(|network| network.ssid)
}

fn is_online(devices: &str) -> bool {
    devices
        .lines()
        .any(|line| matches!(line, "wifi:connected" | "ethernet:connected"))
}

/// One entry per name, strongest first. Hidden networks have no name and are dropped.
fn parse_networks(text: &str) -> Vec<Network> {
    let mut networks: Vec<Network> = Vec::new();
    for line in text.lines() {
        let fields = split_fields(line);
        let [in_use, signal, security, ssid] = fields.as_slice() else {
            continue;
        };
        if ssid.is_empty() {
            continue;
        }
        let network = Network {
            ssid: ssid.clone(),
            signal: signal.parse().unwrap_or(0),
            security: parse_security(security),
            in_use: in_use == "*",
        };
        match networks.iter_mut().find(|known| known.ssid == network.ssid) {
            Some(known) => {
                let in_use = known.in_use || network.in_use;
                if network.signal > known.signal {
                    *known = network;
                }
                known.in_use = in_use;
            }
            None => networks.push(network),
        }
    }
    networks.sort_by_key(|network| (!network.in_use, std::cmp::Reverse(network.signal)));
    networks
}

fn parse_security(text: &str) -> Security {
    let has = |name: &str| text.split_whitespace().any(|word| word == name);
    if has("802.1X") {
        Security::Unsupported
    } else if has("WPA1") || has("WPA2") {
        Security::Wpa
    } else if has("WPA3") {
        Security::Wpa3
    } else if text.is_empty() || text == "--" {
        Security::Open
    } else {
        Security::Unsupported
    }
}

/// `nmcli -t` separates with `:` and escapes `:` and `\` inside values with `\`.
fn split_fields(line: &str) -> Vec<String> {
    let mut fields = vec![String::new()];
    let mut chars = line.chars();
    while let Some(ch) = chars.next() {
        match ch {
            ':' => fields.push(String::new()),
            '\\' => fields.last_mut().unwrap().extend(chars.next()),
            _ => fields.last_mut().unwrap().push(ch),
        }
    }
    fields
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::os::unix::fs::PermissionsExt;

    fn scratch(name: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("photo-frame-wifi-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir.join("wifi.toml")
    }

    fn network(security: Security) -> Network {
        Network {
            ssid: "Home".to_string(),
            signal: 50,
            security,
            in_use: false,
        }
    }

    fn home() -> Saved {
        saved_network(&network(Security::Wpa), "pass word!").unwrap()
    }

    #[test]
    fn networks_are_unescaped_merged_and_sorted() {
        let text = " :40:WPA2:Home\n :80:WPA2:Home\n :90::Caf\\: \\\\ 1\n*:30:WPA2 WPA3:Mine\n :70:WPA2:\n";
        let networks = parse_networks(text);
        let names: Vec<_> = networks
            .iter()
            .map(|n| (n.ssid.as_str(), n.signal))
            .collect();
        assert_eq!(names, [("Mine", 30), ("Caf: \\ 1", 90), ("Home", 80)]);
        assert!(networks[0].in_use);
        assert_eq!(networks[1].security, Security::Open);
    }

    #[test]
    fn security_picks_the_key_type() {
        assert_eq!(parse_security("WPA1 WPA2"), Security::Wpa);
        assert_eq!(parse_security("WPA2 WPA3"), Security::Wpa);
        assert_eq!(parse_security("WPA3"), Security::Wpa3);
        assert_eq!(parse_security("WPA2 802.1X"), Security::Unsupported);
        assert_eq!(parse_security("WEP"), Security::Unsupported);
    }

    #[test]
    fn password_is_checked_before_connecting() {
        assert!(saved_network(&network(Security::Wpa), "short").is_err());
        assert!(saved_network(&network(Security::Wpa), &"a".repeat(64)).is_ok());
        assert!(saved_network(&network(Security::Wpa), &"z".repeat(64)).is_err());
        assert!(saved_network(&network(Security::Unsupported), "password").is_err());
        let open = saved_network(&network(Security::Open), "ignored").unwrap();
        assert_eq!((open.key_mgmt, open.password), (None, String::new()));
    }

    #[test]
    fn online_needs_a_real_connection() {
        assert!(is_online(
            "wifi:connected\nloopback:connected (externally)\n"
        ));
        assert!(is_online("ethernet:connected\n"));
        assert!(!is_online(
            "wifi:disconnected\nloopback:connected (externally)\n"
        ));
        assert!(!is_online("wifi:connecting (getting IP configuration)\n"));
    }

    #[test]
    fn failed_join_keeps_the_previous_network() {
        let path = scratch("fail");
        store(&path, &home()).unwrap();
        let calls = RefCell::new(Vec::new());
        let run = |args: &[&str]| {
            calls.borrow_mut().push(args.join(" "));
            if args.contains(&"up") {
                Err("bad password".to_string())
            } else {
                Ok(String::new())
            }
        };
        let mut other = home();
        other.ssid = "Other".to_string();
        assert_eq!(join(&run, &path, &other).unwrap_err(), "bad password");
        assert_eq!(load(&path).unwrap(), Some(home()));
        let calls = calls.into_inner();
        assert_eq!(
            *calls.last().unwrap(),
            format!("connection delete id {TRIAL}")
        );
        assert!(!calls.contains(&format!("connection delete id {PROFILE}")));
    }

    #[test]
    fn join_saves_privately_and_restore_adds_it_after_a_reboot() {
        let path = scratch("join");
        join(&|_| Ok(String::new()), &path, &home()).unwrap();
        assert_eq!(load(&path).unwrap(), Some(home()));
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);

        let added = |names: &str| {
            let calls = RefCell::new(Vec::new());
            restore(
                &|args| {
                    calls.borrow_mut().push(args.join(" "));
                    Ok(names.to_string())
                },
                &path,
            )
            .unwrap();
            calls.into_inner().iter().any(|call| {
                call.starts_with("connection add save no") && call.ends_with("psk pass word!")
            })
        };
        assert!(added("lo\npreconfigured\n"));
        assert!(!added(&format!("lo\n{PROFILE}\n")));
    }

    #[test]
    fn restore_without_a_saved_network_does_nothing() {
        restore(&|_| panic!("nothing to restore"), &scratch("none")).unwrap();
    }

    #[test]
    fn invalid_file_error_does_not_leak_the_password() {
        let path = scratch("leak");
        fs::write(&path, "password = \"hunter22").unwrap();
        assert!(!load(&path).unwrap_err().contains("hunter22"));
    }
}
