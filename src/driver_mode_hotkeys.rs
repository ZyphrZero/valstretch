use std::collections::HashSet;
use std::fs;
use std::ops::{BitOr, BitOrAssign};
use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::{bail, Context, Result};
use serde::de::Error as DeError;
use serde::ser::SerializeSeq;
use serde::{Deserialize, Deserializer, Serialize, Serializer};

pub const DRIVER_MODE_HOTKEY_SCHEMA_VERSION: u32 = 1;
pub const DRIVER_MODE_HOTKEY_FILE_NAME: &str = "driver-mode-hotkeys.json";

/// Win32's `MOD_NOREPEAT` flag. Every registered driver-mode hotkey should use it.
pub const WIN32_MOD_NOREPEAT: u32 = 0x4000;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub struct HotkeyModifiers(u8);

impl HotkeyModifiers {
    pub const NONE: Self = Self(0);
    pub const CTRL: Self = Self(1 << 0);
    pub const ALT: Self = Self(1 << 1);
    pub const SHIFT: Self = Self(1 << 2);
    pub const WIN: Self = Self(1 << 3);

    const ALL_BITS: u8 = Self::CTRL.0 | Self::ALT.0 | Self::SHIFT.0 | Self::WIN.0;

    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::ALL_BITS == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    pub const fn bits(self) -> u8 {
        self.0
    }

    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns the Win32 `RegisterHotKey` modifier flags without `MOD_NOREPEAT`.
    pub const fn win32_flags(self) -> u32 {
        let mut flags = 0;
        if self.contains(Self::ALT) {
            flags |= 0x0001;
        }
        if self.contains(Self::CTRL) {
            flags |= 0x0002;
        }
        if self.contains(Self::SHIFT) {
            flags |= 0x0004;
        }
        if self.contains(Self::WIN) {
            flags |= 0x0008;
        }
        flags
    }

    pub const fn win32_flags_with_norepeat(self) -> u32 {
        self.win32_flags() | WIN32_MOD_NOREPEAT
    }
}

impl BitOr for HotkeyModifiers {
    type Output = Self;

    fn bitor(self, rhs: Self) -> Self::Output {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for HotkeyModifiers {
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
enum ModifierName {
    Ctrl,
    Alt,
    Shift,
    Win,
}

impl Serialize for HotkeyModifiers {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        let mut sequence = serializer.serialize_seq(None)?;
        for (flag, name) in [
            (Self::CTRL, ModifierName::Ctrl),
            (Self::ALT, ModifierName::Alt),
            (Self::SHIFT, ModifierName::Shift),
            (Self::WIN, ModifierName::Win),
        ] {
            if self.contains(flag) {
                sequence.serialize_element(&name)?;
            }
        }
        sequence.end()
    }
}

impl<'de> Deserialize<'de> for HotkeyModifiers {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let names = Vec::<ModifierName>::deserialize(deserializer)?;
        let mut modifiers = Self::NONE;
        for name in names {
            let modifier = match name {
                ModifierName::Ctrl => Self::CTRL,
                ModifierName::Alt => Self::ALT,
                ModifierName::Shift => Self::SHIFT,
                ModifierName::Win => Self::WIN,
            };
            if modifiers.contains(modifier) {
                return Err(D::Error::custom("快捷键包含重复修饰键"));
            }
            modifiers |= modifier;
        }
        Ok(modifiers)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum HotkeyKey {
    A,
    B,
    C,
    D,
    E,
    F,
    G,
    H,
    I,
    J,
    K,
    L,
    M,
    N,
    O,
    P,
    Q,
    R,
    S,
    T,
    U,
    V,
    W,
    X,
    Y,
    Z,
    Digit0,
    Digit1,
    Digit2,
    Digit3,
    Digit4,
    Digit5,
    Digit6,
    Digit7,
    Digit8,
    Digit9,
    F1,
    F2,
    F3,
    F4,
    F5,
    F6,
    F7,
    F8,
    F9,
    F10,
    F11,
    F12,
    F13,
    F14,
    F15,
    F16,
    F17,
    F18,
    F19,
    F20,
    F21,
    F22,
    F23,
    F24,
    Semicolon,
    Equal,
    Comma,
    Minus,
    Period,
    Slash,
    Backquote,
    BracketLeft,
    Backslash,
    BracketRight,
    Quote,
}

impl HotkeyKey {
    pub const ALL: [Self; 71] = [
        Self::A,
        Self::B,
        Self::C,
        Self::D,
        Self::E,
        Self::F,
        Self::G,
        Self::H,
        Self::I,
        Self::J,
        Self::K,
        Self::L,
        Self::M,
        Self::N,
        Self::O,
        Self::P,
        Self::Q,
        Self::R,
        Self::S,
        Self::T,
        Self::U,
        Self::V,
        Self::W,
        Self::X,
        Self::Y,
        Self::Z,
        Self::Digit0,
        Self::Digit1,
        Self::Digit2,
        Self::Digit3,
        Self::Digit4,
        Self::Digit5,
        Self::Digit6,
        Self::Digit7,
        Self::Digit8,
        Self::Digit9,
        Self::F1,
        Self::F2,
        Self::F3,
        Self::F4,
        Self::F5,
        Self::F6,
        Self::F7,
        Self::F8,
        Self::F9,
        Self::F10,
        Self::F11,
        Self::F12,
        Self::F13,
        Self::F14,
        Self::F15,
        Self::F16,
        Self::F17,
        Self::F18,
        Self::F19,
        Self::F20,
        Self::F21,
        Self::F22,
        Self::F23,
        Self::F24,
        Self::Semicolon,
        Self::Equal,
        Self::Comma,
        Self::Minus,
        Self::Period,
        Self::Slash,
        Self::Backquote,
        Self::BracketLeft,
        Self::Backslash,
        Self::BracketRight,
        Self::Quote,
    ];

    pub const fn label(self) -> &'static str {
        match self {
            Self::A => "A",
            Self::B => "B",
            Self::C => "C",
            Self::D => "D",
            Self::E => "E",
            Self::F => "F",
            Self::G => "G",
            Self::H => "H",
            Self::I => "I",
            Self::J => "J",
            Self::K => "K",
            Self::L => "L",
            Self::M => "M",
            Self::N => "N",
            Self::O => "O",
            Self::P => "P",
            Self::Q => "Q",
            Self::R => "R",
            Self::S => "S",
            Self::T => "T",
            Self::U => "U",
            Self::V => "V",
            Self::W => "W",
            Self::X => "X",
            Self::Y => "Y",
            Self::Z => "Z",
            Self::Digit0 => "0",
            Self::Digit1 => "1",
            Self::Digit2 => "2",
            Self::Digit3 => "3",
            Self::Digit4 => "4",
            Self::Digit5 => "5",
            Self::Digit6 => "6",
            Self::Digit7 => "7",
            Self::Digit8 => "8",
            Self::Digit9 => "9",
            Self::F1 => "F1",
            Self::F2 => "F2",
            Self::F3 => "F3",
            Self::F4 => "F4",
            Self::F5 => "F5",
            Self::F6 => "F6",
            Self::F7 => "F7",
            Self::F8 => "F8",
            Self::F9 => "F9",
            Self::F10 => "F10",
            Self::F11 => "F11",
            Self::F12 => "F12",
            Self::F13 => "F13",
            Self::F14 => "F14",
            Self::F15 => "F15",
            Self::F16 => "F16",
            Self::F17 => "F17",
            Self::F18 => "F18",
            Self::F19 => "F19",
            Self::F20 => "F20",
            Self::F21 => "F21",
            Self::F22 => "F22",
            Self::F23 => "F23",
            Self::F24 => "F24",
            Self::Semicolon => ";",
            Self::Equal => "=",
            Self::Comma => ",",
            Self::Minus => "-",
            Self::Period => ".",
            Self::Slash => "/",
            Self::Backquote => "`",
            Self::BracketLeft => "[",
            Self::Backslash => "\\",
            Self::BracketRight => "]",
            Self::Quote => "'",
        }
    }

    /// Returns the virtual-key code accepted by Win32 `RegisterHotKey`.
    pub const fn win32_vk(self) -> u32 {
        match self {
            Self::A => 0x41,
            Self::B => 0x42,
            Self::C => 0x43,
            Self::D => 0x44,
            Self::E => 0x45,
            Self::F => 0x46,
            Self::G => 0x47,
            Self::H => 0x48,
            Self::I => 0x49,
            Self::J => 0x4a,
            Self::K => 0x4b,
            Self::L => 0x4c,
            Self::M => 0x4d,
            Self::N => 0x4e,
            Self::O => 0x4f,
            Self::P => 0x50,
            Self::Q => 0x51,
            Self::R => 0x52,
            Self::S => 0x53,
            Self::T => 0x54,
            Self::U => 0x55,
            Self::V => 0x56,
            Self::W => 0x57,
            Self::X => 0x58,
            Self::Y => 0x59,
            Self::Z => 0x5a,
            Self::Digit0 => 0x30,
            Self::Digit1 => 0x31,
            Self::Digit2 => 0x32,
            Self::Digit3 => 0x33,
            Self::Digit4 => 0x34,
            Self::Digit5 => 0x35,
            Self::Digit6 => 0x36,
            Self::Digit7 => 0x37,
            Self::Digit8 => 0x38,
            Self::Digit9 => 0x39,
            Self::F1 => 0x70,
            Self::F2 => 0x71,
            Self::F3 => 0x72,
            Self::F4 => 0x73,
            Self::F5 => 0x74,
            Self::F6 => 0x75,
            Self::F7 => 0x76,
            Self::F8 => 0x77,
            Self::F9 => 0x78,
            Self::F10 => 0x79,
            Self::F11 => 0x7a,
            Self::F12 => 0x7b,
            Self::F13 => 0x7c,
            Self::F14 => 0x7d,
            Self::F15 => 0x7e,
            Self::F16 => 0x7f,
            Self::F17 => 0x80,
            Self::F18 => 0x81,
            Self::F19 => 0x82,
            Self::F20 => 0x83,
            Self::F21 => 0x84,
            Self::F22 => 0x85,
            Self::F23 => 0x86,
            Self::F24 => 0x87,
            Self::Semicolon => 0xba,
            Self::Equal => 0xbb,
            Self::Comma => 0xbc,
            Self::Minus => 0xbd,
            Self::Period => 0xbe,
            Self::Slash => 0xbf,
            Self::Backquote => 0xc0,
            Self::BracketLeft => 0xdb,
            Self::Backslash => 0xdc,
            Self::BracketRight => 0xdd,
            Self::Quote => 0xde,
        }
    }

    pub fn from_win32_vk(vk: u32) -> Option<Self> {
        Self::ALL.into_iter().find(|key| key.win32_vk() == vk)
    }
}

impl Serialize for HotkeyKey {
    fn serialize<S>(&self, serializer: S) -> std::result::Result<S::Ok, S::Error>
    where
        S: Serializer,
    {
        serializer.serialize_str(self.label())
    }
}

impl<'de> Deserialize<'de> for HotkeyKey {
    fn deserialize<D>(deserializer: D) -> std::result::Result<Self, D::Error>
    where
        D: Deserializer<'de>,
    {
        let value = String::deserialize(deserializer)?;
        Self::from_str(&value).map_err(D::Error::custom)
    }
}

impl FromStr for HotkeyKey {
    type Err = String;

    fn from_str(value: &str) -> std::result::Result<Self, Self::Err> {
        Self::ALL
            .into_iter()
            .find(|key| key.label() == value)
            .ok_or_else(|| format!("不支持的快捷键主键: {value}"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverModeHotkeyBinding {
    pub mode_id: String,
    pub modifiers: HotkeyModifiers,
    pub key: HotkeyKey,
}

impl DriverModeHotkeyBinding {
    pub fn label(&self) -> String {
        format_hotkey(self.modifiers, self.key)
    }

    pub const fn win32_modifiers(&self) -> u32 {
        self.modifiers.win32_flags_with_norepeat()
    }

    pub const fn win32_vk(&self) -> u32 {
        self.key.win32_vk()
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DriverModeHotkeyStore {
    pub schema_version: u32,
    pub bindings: Vec<DriverModeHotkeyBinding>,
}

/// Concise public name used by the application runtime.
pub type DriverModeHotkeys = DriverModeHotkeyStore;

impl Default for DriverModeHotkeyStore {
    fn default() -> Self {
        Self {
            schema_version: DRIVER_MODE_HOTKEY_SCHEMA_VERSION,
            bindings: Vec::new(),
        }
    }
}

impl DriverModeHotkeyStore {
    pub fn load() -> Result<Self> {
        load()
    }

    pub fn save(&self) -> Result<()> {
        save(self)
    }

    pub fn validate(&self) -> Result<()> {
        if self.schema_version != DRIVER_MODE_HOTKEY_SCHEMA_VERSION {
            bail!(
                "driver mode 快捷键 schema 不兼容: expected {}, actual {}",
                DRIVER_MODE_HOTKEY_SCHEMA_VERSION,
                self.schema_version
            );
        }

        let mut mode_ids = HashSet::with_capacity(self.bindings.len());
        let mut combinations = HashSet::with_capacity(self.bindings.len());
        for binding in &self.bindings {
            if binding.mode_id.trim().is_empty() {
                bail!("driver mode 快捷键包含空模式 ID");
            }
            if !mode_ids.insert(binding.mode_id.as_str()) {
                bail!("driver mode 快捷键包含重复模式 ID: {}", binding.mode_id);
            }
            if !combinations.insert((binding.modifiers, binding.key)) {
                bail!("driver mode 快捷键包含重复组合: {}", binding.label());
            }
        }
        Ok(())
    }

    pub fn binding_for(&self, mode_id: &str) -> Option<&DriverModeHotkeyBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.mode_id == mode_id)
    }

    pub fn binding_for_hotkey(
        &self,
        modifiers: HotkeyModifiers,
        key: HotkeyKey,
    ) -> Option<&DriverModeHotkeyBinding> {
        self.bindings
            .iter()
            .find(|binding| binding.modifiers == modifiers && binding.key == key)
    }

    /// Adds or replaces one mode's binding. The store is unchanged on validation failure.
    pub fn set_binding(
        &mut self,
        binding: DriverModeHotkeyBinding,
    ) -> Result<Option<DriverModeHotkeyBinding>> {
        self.validate()?;
        if binding.mode_id.trim().is_empty() {
            bail!("driver mode 快捷键包含空模式 ID");
        }
        if let Some(conflict) = self.bindings.iter().find(|existing| {
            existing.mode_id != binding.mode_id
                && existing.modifiers == binding.modifiers
                && existing.key == binding.key
        }) {
            bail!(
                "快捷键 {} 已绑定到模式 {}",
                binding.label(),
                conflict.mode_id
            );
        }

        if let Some(index) = self
            .bindings
            .iter()
            .position(|existing| existing.mode_id == binding.mode_id)
        {
            let previous = std::mem::replace(&mut self.bindings[index], binding);
            Ok(Some(previous))
        } else {
            self.bindings.push(binding);
            Ok(None)
        }
    }

    pub fn remove_binding(&mut self, mode_id: &str) -> Option<DriverModeHotkeyBinding> {
        let index = self
            .bindings
            .iter()
            .position(|binding| binding.mode_id == mode_id)?;
        Some(self.bindings.remove(index))
    }

    /// Returns bindings whose stable IDs exist in the current display-mode catalog.
    /// Bindings absent from the catalog remain in this store and on disk.
    pub fn bindings_for_catalog<I, S>(&self, mode_ids: I) -> Vec<DriverModeHotkeyBinding>
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let available = mode_ids
            .into_iter()
            .map(|mode_id| mode_id.as_ref().to_owned())
            .collect::<HashSet<_>>();
        self.bindings
            .iter()
            .filter(|binding| available.contains(&binding.mode_id))
            .cloned()
            .collect()
    }
}

pub fn format_hotkey(modifiers: HotkeyModifiers, key: HotkeyKey) -> String {
    let mut parts = Vec::with_capacity(5);
    for (flag, label) in [
        (HotkeyModifiers::CTRL, "Ctrl"),
        (HotkeyModifiers::ALT, "Alt"),
        (HotkeyModifiers::SHIFT, "Shift"),
        (HotkeyModifiers::WIN, "Win"),
    ] {
        if modifiers.contains(flag) {
            parts.push(label);
        }
    }
    parts.push(key.label());
    parts.join(" + ")
}

pub fn driver_mode_hotkeys_path() -> Result<PathBuf> {
    dirs::config_dir()
        .map(|root| root.join("valstretch").join(DRIVER_MODE_HOTKEY_FILE_NAME))
        .context("无法获取用户配置目录")
}

pub fn load() -> Result<DriverModeHotkeyStore> {
    load_from_path(&driver_mode_hotkeys_path()?)
}

pub fn save(store: &DriverModeHotkeyStore) -> Result<()> {
    save_to_path(&driver_mode_hotkeys_path()?, store)
}

pub fn load_from_path(path: &Path) -> Result<DriverModeHotkeyStore> {
    if !path.exists() {
        return Ok(DriverModeHotkeyStore::default());
    }
    let text = fs::read_to_string(path)
        .with_context(|| format!("读取 driver mode 快捷键失败: {}", path.display()))?;
    let store = serde_json::from_str::<DriverModeHotkeyStore>(&text)
        .with_context(|| format!("解析 driver mode 快捷键失败: {}", path.display()))?;
    store.validate()?;
    Ok(store)
}

pub fn save_to_path(path: &Path, store: &DriverModeHotkeyStore) -> Result<()> {
    store.validate()?;
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)
            .with_context(|| format!("创建 driver mode 快捷键目录失败: {}", parent.display()))?;
    }
    let text = serde_json::to_string_pretty(store).context("序列化 driver mode 快捷键失败")?;
    fs::write(path, text)
        .with_context(|| format!("保存 driver mode 快捷键失败: {}", path.display()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_path(name: &str) -> PathBuf {
        std::env::temp_dir().join(format!(
            "valstretch-driver-mode-hotkeys-{name}-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ))
    }

    fn binding(
        mode_id: &str,
        modifiers: HotkeyModifiers,
        key: HotkeyKey,
    ) -> DriverModeHotkeyBinding {
        DriverModeHotkeyBinding {
            mode_id: mode_id.to_owned(),
            modifiers,
            key,
        }
    }

    #[test]
    fn missing_file_loads_an_empty_store() {
        let path = temp_path("missing");
        let store = load_from_path(&path).unwrap();
        assert_eq!(store, DriverModeHotkeyStore::default());
    }

    #[test]
    fn store_round_trips_without_loss() {
        let path = temp_path("round-trip");
        let store = DriverModeHotkeyStore {
            schema_version: DRIVER_MODE_HOTKEY_SCHEMA_VERSION,
            bindings: vec![
                binding(
                    "nvidia-first",
                    HotkeyModifiers::CTRL | HotkeyModifiers::ALT,
                    HotkeyKey::Digit1,
                ),
                binding("existing-second", HotkeyModifiers::NONE, HotkeyKey::F24),
            ],
        };

        save_to_path(&path, &store).unwrap();
        assert_eq!(load_from_path(&path).unwrap(), store);
        let text = fs::read_to_string(&path).unwrap();
        assert!(text.contains(r#""modifiers": ["#));
        assert!(text.contains(r#""key": "1""#));
        fs::remove_file(path).unwrap();
    }

    #[test]
    fn strict_schema_rejects_unknown_fields_and_version() {
        let unknown_top_level = r#"{"schema_version":1,"bindings":[],"extra":true}"#;
        assert!(serde_json::from_str::<DriverModeHotkeyStore>(unknown_top_level).is_err());

        let unknown_binding = r#"{
            "schema_version": 1,
            "bindings": [{"mode_id":"one","modifiers":[],"key":"A","extra":true}]
        }"#;
        assert!(serde_json::from_str::<DriverModeHotkeyStore>(unknown_binding).is_err());

        let store = DriverModeHotkeyStore {
            schema_version: 2,
            bindings: Vec::new(),
        };
        assert!(store.validate().unwrap_err().to_string().contains("schema"));
    }

    #[test]
    fn validation_rejects_empty_and_duplicate_mode_ids() {
        for mode_id in ["", "   "] {
            let store = DriverModeHotkeyStore {
                bindings: vec![binding(mode_id, HotkeyModifiers::NONE, HotkeyKey::A)],
                ..DriverModeHotkeyStore::default()
            };
            assert!(store
                .validate()
                .unwrap_err()
                .to_string()
                .contains("空模式 ID"));
        }

        let store = DriverModeHotkeyStore {
            bindings: vec![
                binding("same", HotkeyModifiers::NONE, HotkeyKey::A),
                binding("same", HotkeyModifiers::CTRL, HotkeyKey::B),
            ],
            ..DriverModeHotkeyStore::default()
        };
        assert!(store
            .validate()
            .unwrap_err()
            .to_string()
            .contains("重复模式 ID"));
    }

    #[test]
    fn validation_rejects_duplicate_combinations() {
        let store = DriverModeHotkeyStore {
            bindings: vec![
                binding("first", HotkeyModifiers::CTRL, HotkeyKey::A),
                binding("second", HotkeyModifiers::CTRL, HotkeyKey::A),
            ],
            ..DriverModeHotkeyStore::default()
        };
        assert!(store
            .validate()
            .unwrap_err()
            .to_string()
            .contains("重复组合"));

        let mut valid = DriverModeHotkeyStore::default();
        valid
            .set_binding(binding("first", HotkeyModifiers::CTRL, HotkeyKey::A))
            .unwrap();
        let error = valid
            .set_binding(binding("second", HotkeyModifiers::CTRL, HotkeyKey::A))
            .unwrap_err();
        assert!(error.to_string().contains("first"));
        assert!(valid.binding_for("second").is_none());
    }

    #[test]
    fn every_supported_key_has_stable_text_and_win32_mapping() {
        assert_eq!(HotkeyKey::ALL.len(), 71);
        let mut labels = HashSet::new();
        let mut virtual_keys = HashSet::new();
        for key in HotkeyKey::ALL {
            assert!(labels.insert(key.label()));
            assert!(virtual_keys.insert(key.win32_vk()));
            assert_eq!(HotkeyKey::from_str(key.label()).unwrap(), key);
            assert_eq!(HotkeyKey::from_win32_vk(key.win32_vk()), Some(key));
        }
        assert_eq!(HotkeyKey::A.win32_vk(), 0x41);
        assert_eq!(HotkeyKey::Z.win32_vk(), 0x5a);
        assert_eq!(HotkeyKey::Digit0.win32_vk(), 0x30);
        assert_eq!(HotkeyKey::Digit9.win32_vk(), 0x39);
        assert_eq!(HotkeyKey::F1.win32_vk(), 0x70);
        assert_eq!(HotkeyKey::F24.win32_vk(), 0x87);
        assert_eq!(HotkeyKey::Semicolon.win32_vk(), 0xba);
        assert_eq!(HotkeyKey::Slash.win32_vk(), 0xbf);
        assert_eq!(HotkeyKey::BracketLeft.win32_vk(), 0xdb);
        assert_eq!(HotkeyKey::Quote.win32_vk(), 0xde);
    }

    #[test]
    fn modifier_combinations_have_stable_text_and_win32_mapping() {
        for bits in 0..=15 {
            let modifiers = HotkeyModifiers::from_bits(bits).unwrap();
            let serialized = serde_json::to_string(&modifiers).unwrap();
            assert_eq!(
                serde_json::from_str::<HotkeyModifiers>(&serialized).unwrap(),
                modifiers
            );
        }
        assert!(HotkeyModifiers::from_bits(16).is_none());
        assert_eq!(HotkeyModifiers::NONE.win32_flags(), 0);
        assert_eq!(HotkeyModifiers::ALT.win32_flags(), 0x0001);
        assert_eq!(HotkeyModifiers::CTRL.win32_flags(), 0x0002);
        assert_eq!(HotkeyModifiers::SHIFT.win32_flags(), 0x0004);
        assert_eq!(HotkeyModifiers::WIN.win32_flags(), 0x0008);
        let all = HotkeyModifiers::CTRL
            | HotkeyModifiers::ALT
            | HotkeyModifiers::SHIFT
            | HotkeyModifiers::WIN;
        assert_eq!(all.win32_flags_with_norepeat(), 0x400f);
        assert_eq!(
            format_hotkey(all, HotkeyKey::Digit1),
            "Ctrl + Alt + Shift + Win + 1"
        );
    }

    #[test]
    fn unmodified_letter_digit_function_and_punctuation_keys_are_valid() {
        for key in [
            HotkeyKey::A,
            HotkeyKey::Digit7,
            HotkeyKey::F8,
            HotkeyKey::Slash,
        ] {
            let store = DriverModeHotkeyStore {
                bindings: vec![binding(key.label(), HotkeyModifiers::NONE, key)],
                ..DriverModeHotkeyStore::default()
            };
            store.validate().unwrap();
            assert_eq!(store.bindings[0].label(), key.label());
        }
    }

    #[test]
    fn catalog_filter_does_not_remove_absent_persisted_bindings() {
        let store = DriverModeHotkeyStore {
            bindings: vec![
                binding("present", HotkeyModifiers::CTRL, HotkeyKey::A),
                binding("temporarily-absent", HotkeyModifiers::ALT, HotkeyKey::B),
            ],
            ..DriverModeHotkeyStore::default()
        };

        let filtered = store.bindings_for_catalog(["present", "unbound"]);
        assert_eq!(filtered, vec![store.bindings[0].clone()]);
        assert!(store.binding_for("temporarily-absent").is_some());
        assert_eq!(store.bindings.len(), 2);
    }

    #[test]
    fn removing_one_mode_preserves_other_bindings() {
        let mut store = DriverModeHotkeyStore {
            bindings: vec![
                binding("remove", HotkeyModifiers::CTRL, HotkeyKey::A),
                binding("keep", HotkeyModifiers::ALT, HotkeyKey::B),
            ],
            ..DriverModeHotkeyStore::default()
        };

        assert_eq!(store.remove_binding("remove").unwrap().mode_id, "remove");
        assert!(store.binding_for("remove").is_none());
        assert_eq!(
            store.bindings,
            vec![binding("keep", HotkeyModifiers::ALT, HotkeyKey::B)]
        );
        assert!(store.remove_binding("missing").is_none());
    }

    #[test]
    fn unknown_or_duplicate_serialized_modifier_and_key_values_are_rejected() {
        for invalid in [r#"["ctrl","ctrl"]"#, r#"["control"]"#, r#"["ctrl",1]"#] {
            assert!(serde_json::from_str::<HotkeyModifiers>(invalid).is_err());
        }
        for invalid in [r#""a""#, r#""F25""#, r#""Enter""#, "1"] {
            assert!(serde_json::from_str::<HotkeyKey>(invalid).is_err());
        }
    }
}
