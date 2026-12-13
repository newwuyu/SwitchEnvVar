use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};

mod groups;
mod moves;

pub(crate) use groups::merge_path;
pub(crate) use groups::same_groups;
pub use groups::{disable_all, edit, prioritize, set_enabled, undo};
pub use moves::{Location, MoveRequest, move_batch};

#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("{0}")]
    Invalid(String),
    #[error("{0}")]
    Conflict(String),
    #[error("有未完成的修改，请先执行恢复。")]
    Pending,
    #[error("{source}\n{recovery}")]
    Execution {
        source: Box<Error>,
        recovery: &'static str,
    },
    #[error(transparent)]
    Io(#[from] std::io::Error),
    #[error(transparent)]
    Json(#[from] serde_json::Error),
}

pub type Result<T> = std::result::Result<T, Error>;

pub(crate) fn invalid(message: impl Into<String>) -> Error {
    Error::Invalid(message.into())
}

pub(crate) fn conflict(message: impl Into<String>) -> Error {
    Error::Conflict(message.into())
}

/// Scope is encoded as 0 for the user and 1 for the machine in existing files.
pub type Scope = i32;
pub const USER: Scope = 0;
pub const SYSTEM: Scope = 1;
pub const STRING: i32 = 1;
pub const EXPAND_STRING: i32 = 2;

pub(crate) fn protected_name(name: &str) -> bool {
    matches!(
        invariant_uppercase(name).as_str(),
        "SYSTEMROOT" | "WINDIR" | "COMSPEC" | "SYSTEMDRIVE"
    )
}

fn scope_label(scope: Scope) -> &'static str {
    if scope == SYSTEM { "系统" } else { "用户" }
}

fn validate_scope(scope: Scope) -> Result<()> {
    if !matches!(scope, USER | SYSTEM) {
        return Err(invalid("无效的变量范围。"));
    }
    Ok(())
}

pub(crate) fn invariant_uppercase(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_uppercase();
    }
    #[cfg(all(windows, target_arch = "x86_64"))]
    {
        use std::ptr::null;
        use windows_sys::Win32::Globalization::{LCMAP_UPPERCASE, LCMapStringEx};

        // The existing .NET Framework keys use the Windows invariant casing table.
        // Rust's Unicode full casing would merge distinct legacy keys such as ı and I.
        let original: Vec<_> = text.encode_utf16().collect();
        let mut upper = vec![0; original.len()];
        let invariant_locale = [0];
        let written = unsafe {
            LCMapStringEx(
                invariant_locale.as_ptr(),
                LCMAP_UPPERCASE,
                original.as_ptr(),
                original.len() as i32,
                upper.as_mut_ptr(),
                upper.len() as i32,
                null(),
                null(),
                0,
            )
        };
        if written > 0 {
            return String::from_utf16_lossy(&upper[..written as usize]);
        }
    }
    text.chars()
        .map(|character| {
            let mut uppercase = character.to_uppercase();
            let first = uppercase.next().unwrap_or(character);
            if uppercase.next().is_some() {
                character
            } else {
                first
            }
        })
        .collect()
}

fn trimmed(text: &str) -> &str {
    text.trim_matches(char::is_whitespace)
}

#[derive(Clone, Debug, Eq, Hash, Ord, PartialEq, PartialOrd)]
pub(crate) struct Key(Scope, String);

impl Key {
    pub(crate) fn new(scope: Scope, name: &str) -> Self {
        Self(scope, invariant_uppercase(name))
    }

    fn description_key(&self) -> String {
        format!("{}:{}", self.0, self.1)
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Variable {
    pub name: String,
    #[serde(default, deserialize_with = "null_string")]
    pub value: String,
    pub scope: Scope,
    pub kind: i32,
    pub exists: bool,
}

impl Variable {
    pub fn missing(name: impl Into<String>, scope: Scope) -> Self {
        Self {
            name: name.into(),
            value: String::new(),
            scope,
            kind: STRING,
            exists: false,
        }
    }

    pub(crate) fn key(&self) -> Key {
        Key::new(self.scope, &self.name)
    }

    pub(crate) fn same_value(&self, other: &Self) -> bool {
        self.exists == other.exists
            && (!self.exists || self.kind == other.kind && self.value == other.value)
    }

    pub(crate) fn require_string(&self) -> Result<()> {
        if self.exists && !matches!(self.kind, STRING | EXPAND_STRING) {
            return Err(invalid(format!(
                "{} 的注册表类型不是字符串，无法安全修改。",
                self.name
            )));
        }
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
pub enum Mode {
    Set,
    Prepend,
    Append,
    Delete,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Entry {
    pub name: String,
    pub value: String,
    pub scope: Scope,
    pub kind: i32,
    pub mode: Mode,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

impl Entry {
    fn key(&self) -> Key {
        Key::new(self.scope, &self.name)
    }

    fn operation(&self) -> Self {
        Self {
            description: None,
            ..self.clone()
        }
    }

    fn same_operation(&self, other: &Self) -> bool {
        self.name == other.name
            && self.value == other.value
            && self.scope == other.scope
            && self.kind == other.kind
            && self.mode == other.mode
    }

    pub fn validate(&self) -> Result<()> {
        if self.name.is_empty()
            || self.name != trimmed(&self.name)
            || self.name.contains(['=', '\0', '\r', '\n'])
        {
            return Err(invalid("变量名不能为空，不能含等号、换行或首尾空格。"));
        }
        if self.name.encode_utf16().count() > 255 {
            return Err(invalid("变量名过长（最多 255 个字符）。"));
        }
        validate_scope(self.scope)?;
        if !matches!(self.kind, STRING | EXPAND_STRING) {
            return Err(invalid("只支持字符串和可展开字符串。"));
        }
        if self.value.contains('\0') || self.value.encode_utf16().count() > 32766 {
            return Err(invalid("变量值不能包含空字符，且不能超过 32766 个字符。"));
        }
        if protected_name(&self.name) {
            return Err(invalid(format!(
                "Windows 基础变量 {} 不能由配置组修改。",
                self.name
            )));
        }
        if matches!(self.mode, Mode::Append | Mode::Prepend) && trimmed(&self.value).is_empty() {
            return Err(invalid("追加或前置的列表不能为空。"));
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Profile {
    pub id: String,
    pub name: String,
    #[serde(default, deserialize_with = "null_string")]
    pub note: String,
    pub entries: Vec<Entry>,
}

impl Profile {
    pub(crate) fn validate_entries(&self) -> Result<()> {
        let mut keys = BTreeSet::new();
        for entry in &self.entries {
            entry.validate()?;
            if !keys.insert(entry.key()) {
                return Err(invalid(format!(
                    "{} 包含重复变量：{}",
                    self.name, entry.name
                )));
            }
        }
        Ok(())
    }
}

fn null_string<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> std::result::Result<String, D::Error> {
    Ok(Option::<String>::deserialize(deserializer)?.unwrap_or_default())
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub(crate) struct Lease {
    pub(crate) profile_id: String,
    #[serde(default, deserialize_with = "null_string")]
    pub(crate) profile_name: String,
    pub(crate) original: Vec<Variable>,
    pub(crate) applied: Vec<Variable>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) entries: Option<Vec<Entry>>,
}

impl Lease {
    pub(crate) fn entries(&self) -> &[Entry] {
        self.entries.as_deref().unwrap_or_default()
    }

    fn normalize(&mut self) -> Result<()> {
        if trimmed(&self.profile_id).is_empty() {
            return Err(invalid("配置组的恢复信息损坏。"));
        }
        let entries = self.entries.get_or_insert_with(|| {
            self.applied
                .iter()
                .map(|value| Entry {
                    name: value.name.clone(),
                    value: value.value.clone(),
                    scope: value.scope,
                    kind: value.kind,
                    mode: if value.exists {
                        Mode::Set
                    } else {
                        Mode::Delete
                    },
                    description: None,
                })
                .collect()
        });
        let keys: BTreeSet<_> = entries.iter().map(Entry::key).collect();
        if keys.len() != entries.len()
            || keys.len() != self.original.len()
            || keys.len() != self.applied.len()
            || keys != self.original.iter().map(Variable::key).collect()
            || keys != self.applied.iter().map(Variable::key).collect()
        {
            return Err(invalid("配置组变量的备份不完整。"));
        }
        for entry in entries {
            entry.validate()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Change {
    pub before: Variable,
    pub after: Variable,
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct ProfileEntryChange {
    pub profile_id: String,
    pub profile_name: String,
    pub before: Option<Entry>,
    pub after: Option<Entry>,
}

impl ProfileEntryChange {
    fn key(&self) -> Result<Key> {
        match (&self.before, &self.after) {
            (Some(before), Some(after)) if before.key() != after.key() => {
                Err(invalid("配置组修改前后必须是同一变量。"))
            }
            (Some(entry), _) | (_, Some(entry)) => Ok(entry.key()),
            _ => Err(invalid("无效的配置组修改。")),
        }
    }

    pub(crate) fn validate_all(changes: &[Self], state: &State) -> Result<()> {
        let mut seen = BTreeSet::new();
        for change in changes {
            let key = change.key()?;
            if !seen.insert((&change.profile_id, key.clone())) {
                return Err(invalid("同一配置组变量不能重复修改。"));
            }
            let profile = state.profile(&change.profile_id)?;
            let actual = profile.entries.iter().find(|entry| entry.key() == key);
            if !same_entry(actual, change.before.as_ref()) {
                return Err(conflict(format!(
                    "配置组中的变量已修改：{}。请重新预览。",
                    key.1
                )));
            }
            if let Some(after) = &change.after {
                after.validate()?;
            }
        }
        Ok(())
    }

    pub(crate) fn apply_all(changes: &[Self], state: &mut State) -> Result<()> {
        for change in changes {
            let key = change.key()?;
            let profile = state
                .profiles
                .iter_mut()
                .find(|p| p.id == change.profile_id)
                .ok_or_else(|| conflict("相关配置组已被删除。"))?;
            let index = profile.entries.iter().position(|entry| entry.key() == key);
            match (index, &change.after) {
                (Some(index), Some(entry)) => profile.entries[index] = entry.clone(),
                (None, Some(entry)) => profile.entries.push(entry.clone()),
                (Some(index), None) => {
                    profile.entries.remove(index);
                }
                (None, None) => {}
            }
        }
        Ok(())
    }
}

fn same_entry(left: Option<&Entry>, right: Option<&Entry>) -> bool {
    match (left, right) {
        (Some(left), Some(right)) => {
            left.same_operation(right)
                && left.description.as_deref().unwrap_or_default()
                    == right.description.as_deref().unwrap_or_default()
        }
        (None, None) => true,
        _ => false,
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct DescriptionChange {
    pub name: String,
    pub scope: Scope,
    pub before: Option<String>,
    pub after: Option<String>,
}

impl DescriptionChange {
    fn key(&self) -> Key {
        Key::new(self.scope, &self.name)
    }

    pub(crate) fn validate_all(changes: &[Self], state: &State) -> Result<()> {
        for change in changes {
            if state.description(change.scope, &change.name) != change.before.as_deref() {
                return Err(conflict(format!(
                    "{} 的本机描述已修改，请重新预览。",
                    change.name
                )));
            }
        }
        Ok(())
    }

    pub(crate) fn apply_all(changes: &[Self], state: &mut State) {
        for change in changes {
            state.set_description(change.scope, &change.name, change.after.as_deref());
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct History {
    pub id: String,
    pub label: String,
    pub time: String,
    pub changes: Vec<Change>,
    pub(crate) before_lease: Option<Lease>,
    pub(crate) after_lease: Option<Lease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) before_groups: Option<Vec<Lease>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) after_groups: Option<Vec<Lease>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub composition_note: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) after_conditions: Option<Vec<Variable>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub profile_changes: Option<Vec<ProfileEntryChange>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description_changes: Option<Vec<DescriptionChange>>,
}

impl History {
    fn has_effect(&self) -> bool {
        !self.changes.is_empty()
            || self
                .profile_changes
                .as_ref()
                .is_some_and(|items| !items.is_empty())
            || self
                .description_changes
                .as_ref()
                .is_some_and(|items| !items.is_empty())
            || !same_groups(
                self.before_groups.as_deref().unwrap_or_default(),
                self.after_groups.as_deref().unwrap_or_default(),
            )
    }

    pub(crate) fn normalize(&mut self) -> Result<()> {
        let before = self
            .before_groups
            .get_or_insert_with(|| self.before_lease.clone().into_iter().collect());
        let after = self
            .after_groups
            .get_or_insert_with(|| self.after_lease.clone().into_iter().collect());
        for group in before.iter_mut().chain(after) {
            group.normalize()?;
        }
        Ok(())
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct State {
    version: u32,
    #[serde(rename = "UserSid")]
    pub user_sid: Option<String>,
    pub profiles: Vec<Profile>,
    active: Option<Lease>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    active_groups: Option<Vec<Lease>>,
    pub history: Vec<History>,
    #[serde(
        default,
        with = "description_pairs",
        skip_serializing_if = "Option::is_none"
    )]
    local_descriptions: Option<BTreeMap<String, String>>,
}

impl Default for State {
    fn default() -> Self {
        Self {
            version: 2,
            user_sid: None,
            profiles: Vec::new(),
            active: None,
            active_groups: Some(Vec::new()),
            history: Vec::new(),
            local_descriptions: None,
        }
    }
}

impl State {
    pub fn latest_change(&self) -> Option<&History> {
        self.history.iter().find(|item| item.has_effect())
    }

    pub(crate) fn needs_apply(&self, profile: &Profile) -> bool {
        self.groups()
            .iter()
            .find(|group| group.profile_id == profile.id)
            .is_some_and(|group| {
                group.entries().len() != profile.entries.len()
                    || !group
                        .entries()
                        .iter()
                        .zip(&profile.entries)
                        .all(|(a, b)| a.same_operation(b))
            })
    }

    pub(crate) fn external_changes(&self, snapshot: &Snapshot) -> usize {
        let mut seen = BTreeSet::new();
        self.groups()
            .iter()
            .rev()
            .flat_map(|group| &group.applied)
            .filter(|value| {
                let key = value.key();
                let differs = snapshot
                    .0
                    .get(&key)
                    .map_or(value.exists, |actual| !actual.same_value(value));
                seen.insert(key) && differs
            })
            .count()
    }

    pub fn create_profile(&mut self, name: &str, note: &str) -> Result<String> {
        let name = profile_name(name)?;
        let id = uuid::Uuid::new_v4().simple().to_string();
        self.profiles.push(Profile {
            id: id.clone(),
            name,
            note: trimmed(note).to_owned(),
            entries: Vec::new(),
        });
        Ok(id)
    }

    pub fn rename_profile(&mut self, id: &str, name: &str, note: &str) -> Result<()> {
        let profile = self.profile_mut(id)?;
        profile.name = profile_name(name)?;
        profile.note = trimmed(note).to_owned();
        self.assign_groups(self.groups().to_vec());
        Ok(())
    }

    pub fn duplicate_profile(&mut self, id: &str) -> Result<String> {
        let mut profile = self.profile(id)?.clone();
        profile.id = uuid::Uuid::new_v4().simple().to_string();
        profile.name.push_str("（副本）");
        let id = profile.id.clone();
        self.profiles.push(profile);
        Ok(id)
    }

    pub fn remove_profile(&mut self, id: &str) -> Result<()> {
        self.profile(id)?;
        if self.active_profile_ids().any(|active| active == id) {
            return Err(invalid("请先停用此配置组，再删除它。"));
        }
        self.profiles.retain(|profile| profile.id != id);
        Ok(())
    }

    pub fn save_profile_entry(
        &mut self,
        id: &str,
        original: Option<(Scope, &str)>,
        entry: Entry,
    ) -> Result<()> {
        entry.validate()?;
        let original = original.map(|(scope, name)| Key::new(scope, name));
        let next_key = entry.key();
        let profile = self.profile_mut(id)?;
        if profile
            .entries
            .iter()
            .any(|existing| existing.key() == next_key && original.as_ref() != Some(&next_key))
        {
            return Err(invalid(format!(
                "当前配置组中已存在同范围变量：{}",
                entry.name
            )));
        }
        if let Some(index) = profile
            .entries
            .iter()
            .position(|existing| original.as_ref() == Some(&existing.key()))
        {
            profile.entries[index] = entry;
        } else {
            profile.entries.push(entry);
        }
        Ok(())
    }

    pub fn remove_profile_entry(&mut self, id: &str, scope: Scope, name: &str) -> Result<()> {
        let key = Key::new(scope, name);
        self.profile_mut(id)?
            .entries
            .retain(|entry| entry.key() != key);
        Ok(())
    }

    pub fn set_description(&mut self, scope: Scope, name: &str, text: Option<&str>) {
        let key = Key::new(scope, name).description_key();
        if let Some(text) = text.filter(|text| !text.is_empty()) {
            self.local_descriptions
                .get_or_insert_with(BTreeMap::new)
                .insert(key, text.to_owned());
        } else if let Some(descriptions) = &mut self.local_descriptions {
            descriptions.remove(&key);
        }
    }

    pub fn description(&self, scope: Scope, name: &str) -> Option<&str> {
        self.local_descriptions
            .as_ref()?
            .get(&Key::new(scope, name).description_key())
            .map(String::as_str)
    }

    pub fn active_profile_ids(&self) -> impl Iterator<Item = &str> {
        self.groups().iter().map(|group| group.profile_id.as_str())
    }

    pub fn owners_of(&self, scope: Scope, name: &str) -> impl Iterator<Item = &str> {
        let key = Key::new(scope, name);
        self.groups()
            .iter()
            .filter(move |group| group.entries().iter().any(|entry| entry.key() == key))
            .map(|group| group.profile_id.as_str())
    }

    pub(crate) fn profile(&self, id: &str) -> Result<&Profile> {
        self.profiles
            .iter()
            .find(|profile| profile.id == id)
            .ok_or_else(|| conflict("相关配置组已被删除，请重新选择配置组。"))
    }

    fn profile_mut(&mut self, id: &str) -> Result<&mut Profile> {
        self.profiles
            .iter_mut()
            .find(|profile| profile.id == id)
            .ok_or_else(|| conflict("相关配置组已被删除，请重新选择配置组。"))
    }

    pub(crate) fn groups(&self) -> &[Lease] {
        self.active_groups.as_deref().unwrap_or_default()
    }

    pub(crate) fn assign_groups(&mut self, mut groups: Vec<Lease>) {
        for group in &mut groups {
            if let Ok(profile) = self.profile(&group.profile_id) {
                group.profile_name.clone_from(&profile.name);
            }
        }
        self.version = 2;
        self.active = (groups.len() == 1).then(|| groups[0].clone());
        self.active_groups = Some(groups);
    }

    pub(crate) fn normalize(&mut self) -> Result<()> {
        if !matches!(self.version, 1 | 2) {
            return Err(invalid("数据格式不受支持。"));
        }
        let mut ids = BTreeSet::new();
        for profile in &self.profiles {
            if trimmed(&profile.id).is_empty()
                || trimmed(&profile.name).is_empty()
                || !ids.insert(&profile.id)
            {
                return Err(invalid("配置组数据损坏或有重复 ID。"));
            }
        }
        let mut groups = match (self.version, self.active_groups.take()) {
            (2, Some(groups)) => groups,
            _ => self.active.clone().into_iter().collect(),
        };
        let mut active_ids = BTreeSet::new();
        for group in &mut groups {
            group.normalize()?;
            if !active_ids.insert(group.profile_id.clone()) {
                return Err(invalid("启用的配置组有重复 ID。"));
            }
        }
        for item in &mut self.history {
            item.normalize()?;
        }
        self.assign_groups(groups);
        Ok(())
    }
}

fn profile_name(name: &str) -> Result<String> {
    let name = trimmed(name);
    if name.is_empty() {
        return Err(invalid("配置组名称不能为空。"));
    }
    Ok(name.to_owned())
}

mod description_pairs {
    use super::*;

    #[derive(Serialize, Deserialize)]
    #[serde(rename_all = "PascalCase")]
    struct Pair<K, V> {
        key: K,
        value: V,
    }

    pub fn serialize<S: serde::Serializer>(
        value: &Option<BTreeMap<String, String>>,
        serializer: S,
    ) -> std::result::Result<S::Ok, S::Error> {
        value
            .as_ref()
            .map(|entries| {
                entries
                    .iter()
                    .map(|(key, value)| Pair { key, value })
                    .collect::<Vec<_>>()
            })
            .serialize(serializer)
    }

    pub fn deserialize<'de, D: serde::Deserializer<'de>>(
        deserializer: D,
    ) -> std::result::Result<Option<BTreeMap<String, String>>, D::Error> {
        Ok(
            Option::<Vec<Pair<String, String>>>::deserialize(deserializer)?.map(|pairs| {
                pairs
                    .into_iter()
                    .map(|pair| (pair.key, pair.value))
                    .collect()
            }),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "PascalCase")]
pub struct Pending {
    pub transaction: History,
    pub before_state: State,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Snapshot(BTreeMap<Key, Variable>);

impl Snapshot {
    pub fn get(&self, name: &str, scope: Scope) -> Variable {
        self.0
            .get(&Key::new(scope, name))
            .cloned()
            .unwrap_or_else(|| Variable::missing(name, scope))
    }

    pub fn put(&mut self, value: Variable) {
        let key = value.key();
        if value.exists {
            self.0.insert(key, value);
        } else {
            self.0.remove(&key);
        }
    }

    pub fn values(&self) -> impl Iterator<Item = &Variable> {
        self.0.values()
    }
}

#[derive(Clone, Debug, Default)]
pub struct Plan {
    pub label: String,
    pub changes: Vec<Change>,
    pub(crate) preconditions: Vec<Variable>,
    pub(crate) before_groups: Vec<Lease>,
    pub(crate) next_groups: Vec<Lease>,
    pub composition_note: Option<String>,
    pub profile_changes: Vec<ProfileEntryChange>,
    pub description_changes: Vec<DescriptionChange>,
}

impl Plan {
    pub fn has_effect(&self) -> bool {
        !self.changes.is_empty()
            || !self.profile_changes.is_empty()
            || !self.description_changes.is_empty()
            || !same_groups(&self.before_groups, &self.next_groups)
    }

    fn description(&mut self, state: &State, name: &str, scope: Scope, after: Option<&str>) {
        let after = after.filter(|text| !text.is_empty());
        let before = state.description(scope, name);
        if before != after {
            self.description_changes.push(DescriptionChange {
                name: name.into(),
                scope,
                before: before.map(str::to_owned),
                after: after.map(str::to_owned),
            });
        }
    }
}
