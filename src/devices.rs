//! Device profiles and their on-disk store.
//!
//! Only non-secret connection data lives here: display name, host, port and
//! optional user name. Passwords and private keys stay with the system's SSH
//! client and never enter this application's config.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};

pub const LOCAL_ID: &str = "local";
pub const LOCAL_NAME: &str = "这台电脑";
const FILE_VERSION: u32 = 1;

static ID_SEQUENCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Device {
    pub id: String,
    #[serde(default)]
    pub name: String,
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub username: String,
}

fn default_port() -> u16 {
    22
}

impl Device {
    /// The name shown in the list and terminal header; an unnamed device falls
    /// back to its (trimmed) host.
    pub fn title(&self) -> &str {
        let name = self.name.trim();
        if name.is_empty() {
            self.host.trim()
        } else {
            name
        }
    }

    pub fn destination(&self) -> String {
        let host = self.host.trim();
        let user = self.username.trim();
        if user.is_empty() {
            host.to_owned()
        } else {
            format!("{user}@{host}")
        }
    }

    pub fn address(&self) -> String {
        format!("{}:{}", self.destination(), self.port)
    }

    /// Arguments for the system OpenSSH client. They are passed as separate
    /// argv entries (never through a shell), and the host is checked so it
    /// cannot be interpreted as an option.
    pub fn ssh_args(&self) -> Result<Vec<String>, String> {
        DeviceFields::from_device(self).validate()?;

        let mut args = vec![
            "-p".to_owned(),
            self.port.to_string(),
            "-o".to_owned(),
            "ConnectTimeout=10".to_owned(),
            "-o".to_owned(),
            "ServerAliveInterval=30".to_owned(),
        ];
        let user = self.username.trim();
        if !user.is_empty() {
            args.push("-l".to_owned());
            args.push(user.to_owned());
        }
        args.push(self.host.trim().to_owned());
        Ok(args)
    }
}

/// Raw text collected from the add/edit form. `validate` trims it and checks
/// both what the list will show and what will later be handed to ssh.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DeviceFields {
    pub name: String,
    pub host: String,
    pub port: String,
    pub username: String,
}

impl DeviceFields {
    pub fn from_device(device: &Device) -> Self {
        Self {
            name: device.name.clone(),
            host: device.host.clone(),
            port: device.port.to_string(),
            username: device.username.clone(),
        }
    }

    pub fn validate(self) -> Result<DeviceFields, String> {
        let host = self.host.trim();
        if host.is_empty() {
            return Err("请填写主机地址".into());
        }
        if host.starts_with('-') {
            return Err("主机地址不能以 - 开头".into());
        }
        if host.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("主机地址不能包含空白或控制字符".into());
        }

        let username = self.username.trim();
        if username.chars().any(|c| c.is_whitespace() || c.is_control()) {
            return Err("用户名不能包含空白或控制字符".into());
        }
        if username.starts_with('-') {
            return Err("用户名不能以 - 开头".into());
        }

        let port_text = self.port.trim();
        if port_text.is_empty() {
            return Err("请填写端口（SSH 默认是 22）".into());
        }
        let port: u16 = port_text
            .parse()
            .map_err(|_| "端口应为 1–65535 之间的数字".to_owned())?;
        if port == 0 {
            return Err("端口应为 1–65535 之间的数字".into());
        }

        let name = self.name.trim();
        if name.chars().any(char::is_control) {
            return Err("名称不能包含控制字符".into());
        }

        Ok(DeviceFields {
            name: name.to_owned(),
            host: host.to_owned(),
            port: port.to_string(),
            username: username.to_owned(),
        })
    }
}

pub fn next_device_id() -> String {
    let millis = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis())
        .unwrap_or(0);
    let sequence = ID_SEQUENCE.fetch_add(1, Ordering::Relaxed);
    format!("ssh-{millis:x}-{sequence:x}")
}

#[derive(Debug, Serialize, Deserialize)]
struct DeviceFile {
    #[serde(default = "file_version")]
    version: u32,
    #[serde(default)]
    devices: Vec<Device>,
}

fn file_version() -> u32 {
    FILE_VERSION
}

/// `%APPDATA%\ff-term\devices.json`, or `FF_TERM_DATA_DIR/devices.json` when
/// the environment override is set (used by development runs and tests).
pub fn default_store_path() -> PathBuf {
    if let Some(dir) = std::env::var_os("FF_TERM_DATA_DIR") {
        if !dir.is_empty() {
            return PathBuf::from(dir).join("devices.json");
        }
    }
    if let Some(appdata) = std::env::var_os("APPDATA") {
        if !appdata.is_empty() {
            return PathBuf::from(appdata).join("ff-term").join("devices.json");
        }
    }
    if let Some(home) = std::env::var_os("HOME").or_else(|| std::env::var_os("USERPROFILE")) {
        if !home.is_empty() {
            return PathBuf::from(home)
                .join(".config")
                .join("ff-term")
                .join("devices.json");
        }
    }
    PathBuf::from("ff-term-data").join("devices.json")
}

#[derive(Clone, Debug)]
pub struct DeviceStore {
    pub path: PathBuf,
    pub devices: Vec<Device>,
}

impl DeviceStore {
    pub fn empty_at(path: PathBuf) -> Self {
        Self {
            path,
            devices: Vec::new(),
        }
    }

    pub fn load(path: PathBuf) -> Result<Self, String> {
        if !path.exists() {
            return Ok(Self::empty_at(path));
        }
        let text = fs::read_to_string(&path)
            .map_err(|error| format!("无法读取 {}：{error}", path.display()))?;
        let file: DeviceFile = serde_json::from_str(&text)
            .map_err(|error| format!("设备配置不是有效的 JSON：{error}"))?;
        if file.version > FILE_VERSION {
            return Err(format!(
                "设备配置版本 {} 高于此程序支持的版本 {FILE_VERSION}",
                file.version
            ));
        }
        let mut seen = std::collections::HashSet::new();
        let devices = file
            .devices
            .into_iter()
            .filter(|device| device.id != LOCAL_ID && seen.insert(device.id.clone()))
            .collect();
        Ok(Self { path, devices })
    }

    /// Load the user's store, recovering from a damaged file by moving it
    /// aside instead of silently overwriting it on the next save.
    pub fn load_or_recover(path: PathBuf) -> (Self, Option<String>) {
        match Self::load(path.clone()) {
            Ok(store) => (store, None),
            Err(error) => {
                let backup = path.with_extension("json.bak");
                let backup_note = match fs::copy(&path, &backup) {
                    Ok(_) => {
                        let _ = fs::remove_file(&path);
                        format!("原文件已备份到 {}", backup.display())
                    }
                    Err(copy_error) => format!(
                        "备份原文件失败：{copy_error}；原文件仍保留在 {}",
                        path.display()
                    ),
                };
                (
                    Self::empty_at(path),
                    Some(format!(
                        "{error}。已重置设备列表；{backup_note}。"
                    )),
                )
            }
        }
    }

    pub fn add(&mut self, mut device: Device) -> Result<(), String> {
        if device.id.is_empty() || device.id == LOCAL_ID {
            device.id = next_device_id();
        }
        let mut next = self.devices.clone();
        next.push(device);
        self.commit(next)
    }

    pub fn update(&mut self, device: Device) -> Result<(), String> {
        let Some(index) = self.devices.iter().position(|item| item.id == device.id) else {
            return Err("要修改的设备已不存在".into());
        };
        let mut next = self.devices.clone();
        next[index] = device;
        self.commit(next)
    }

    pub fn remove(&mut self, id: &str) -> Result<(), String> {
        let mut next = self.devices.clone();
        let previous_len = next.len();
        next.retain(|device| device.id != id);
        if next.len() == previous_len {
            return Err("要删除的设备已不存在".into());
        }
        self.commit(next)
    }

    pub fn get(&self, id: &str) -> Option<&Device> {
        self.devices.iter().find(|device| device.id == id)
    }

    fn commit(&mut self, next: Vec<Device>) -> Result<(), String> {
        persist_devices(&self.path, &next)?;
        self.devices = next;
        Ok(())
    }
}

/// Write through a sibling temporary file and rename, so an interrupted save
/// cannot leave a half-written `devices.json`.
pub fn persist_devices(path: &Path, devices: &[Device]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .map_err(|error| format!("无法创建配置目录 {}：{error}", parent.display()))?;
    }
    let file = DeviceFile {
        version: FILE_VERSION,
        devices: devices.to_vec(),
    };
    let text = serde_json::to_string_pretty(&file)
        .map_err(|error| format!("无法序列化设备配置：{error}"))?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("devices.json");
    let temp = path.with_file_name(format!(".{file_name}.{}.tmp", std::process::id()));
    fs::write(&temp, text).map_err(|error| format!("无法写入 {}：{error}", temp.display()))?;
    if let Err(error) = fs::rename(&temp, path) {
        let _ = fs::remove_file(&temp);
        return Err(format!("无法保存 {}：{error}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_file(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "ffterm-devices-test-{tag}-{}-{}",
            std::process::id(),
            next_device_id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir.join("devices.json")
    }

    fn sample() -> Device {
        Device {
            id: "ssh-sample".into(),
            name: "开发机".into(),
            host: "dev.example.com".into(),
            port: 2222,
            username: "alice".into(),
        }
    }

    #[test]
    fn validate_trims_fields_and_rejects_bad_values() {
        let fields = DeviceFields {
            name: "  跳板机  ".into(),
            host: "  jump.example.com  ".into(),
            port: " 2200 ".into(),
            username: " alice ".into(),
        }
        .validate()
        .unwrap();
        assert_eq!(fields.name, "跳板机");
        assert_eq!(fields.host, "jump.example.com");
        assert_eq!(fields.port, "2200");
        assert_eq!(fields.username, "alice");

        let invalid = [
            ("", "22", "alice"),
            ("-oProxyCommand=calc", "22", ""),
            ("host name", "22", ""),
            ("host", "0", ""),
            ("host", "70000", ""),
            ("host", "abc", ""),
            ("host", "22", "ali ce"),
            ("host", "22", "-l"),
        ];
        for (host, port, username) in invalid {
            let fields = DeviceFields {
                name: String::new(),
                host: host.into(),
                port: port.into(),
                username: username.into(),
            };
            assert!(fields.validate().is_err(), "{host:?} {port:?} {username:?}");
        }
    }

    #[test]
    fn ssh_args_are_separate_arguments_and_never_contain_secrets() {
        let args = sample().ssh_args().unwrap();
        assert_eq!(
            args,
            [
                "-p",
                "2222",
                "-o",
                "ConnectTimeout=10",
                "-o",
                "ServerAliveInterval=30",
                "-l",
                "alice",
                "dev.example.com",
            ]
        );
        let mut unnamed = sample();
        unnamed.username.clear();
        unnamed.port = 22;
        let args = unnamed.ssh_args().unwrap();
        assert!(!args.contains(&"-l".to_owned()));
        assert_eq!(args.last().unwrap(), "dev.example.com");
    }

    #[test]
    fn store_round_trips_add_update_remove() {
        let path = temp_file("roundtrip");
        let mut store = DeviceStore::load(path.clone()).unwrap();
        store.add(sample()).unwrap();
        let mut changed = sample();
        changed.name = "生产机".into();
        changed.port = 22;
        store.update(changed.clone()).unwrap();

        let loaded = DeviceStore::load(path.clone()).unwrap();
        assert_eq!(loaded.devices, vec![changed.clone()]);
        assert_eq!(loaded.get(&changed.id), Some(&changed));

        let mut store = loaded;
        store.remove(&changed.id).unwrap();
        assert!(store.devices.is_empty());
        let loaded = DeviceStore::load(path).unwrap();
        assert!(loaded.devices.is_empty());
    }

    #[test]
    fn device_title_falls_back_to_host() {
        let mut device = sample();
        device.name = "   ".into();
        assert_eq!(device.title(), "dev.example.com");
        assert_eq!(device.address(), "alice@dev.example.com:2222");
    }

    #[test]
    fn load_deduplicates_ids_and_rejects_unknown_future_versions() {
        let path = temp_file("ids");
        let twice = sample().id.clone();
        let file = DeviceFile {
            version: FILE_VERSION,
            devices: vec![
                Device {
                    id: LOCAL_ID.into(),
                    ..sample()
                },
                sample(),
                Device {
                    id: twice,
                    name: "duplicate".into(),
                    ..sample()
                },
            ],
        };
        fs::write(&path, serde_json::to_string(&file).unwrap()).unwrap();
        let store = DeviceStore::load(path.clone()).unwrap();
        assert_eq!(store.devices.len(), 1);

        let future = serde_json::json!({ "version": 999, "devices": [] });
        fs::write(&path, future.to_string()).unwrap();
        assert!(DeviceStore::load(path).is_err());
    }

    #[test]
    fn damaged_store_is_backed_up_before_reset() {
        let path = temp_file("recover");
        fs::write(&path, "{ this is not json").unwrap();
        let (store, warning) = DeviceStore::load_or_recover(path.clone());
        assert!(store.devices.is_empty());
        assert!(warning.unwrap().contains("备份"));
        assert!(!path.exists());
        let backup = path.with_extension("json.bak");
        assert_eq!(fs::read_to_string(backup).unwrap(), "{ this is not json");
    }
}
