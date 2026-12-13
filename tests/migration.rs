#![cfg(all(windows, target_arch = "x86_64"))]

use std::fs;
use std::path::{Path, PathBuf};

use switchenvvar::domain::{
    EXPAND_STRING, Entry, Error, Location, Mode, MoveRequest, Pending, Profile, Result, STRING,
    SYSTEM, Scope, Snapshot, State, USER, Variable, disable_all, edit, move_batch, prioritize,
    set_enabled, undo,
};
use switchenvvar::engine::{Engine, Environment, Store};
use switchenvvar::store::FileStore;

fn entry(name: &str, value: &str, scope: Scope, kind: i32, mode: Mode) -> Entry {
    Entry {
        name: name.into(),
        value: value.into(),
        scope,
        kind,
        mode,
        description: None,
    }
}

fn variable(name: &str, value: &str, scope: Scope, kind: i32) -> Variable {
    Variable {
        name: name.into(),
        value: value.into(),
        scope,
        kind,
        exists: true,
    }
}

fn profile(id: &str, entries: Vec<Entry>) -> Profile {
    Profile {
        id: id.into(),
        name: id.into(),
        note: String::new(),
        entries,
    }
}

fn local(scope: Scope) -> Location {
    Location {
        profile_id: None,
        scope,
    }
}
fn grouped(scope: Scope, id: &str) -> Location {
    Location {
        profile_id: Some(id.into()),
        scope,
    }
}

#[derive(Default)]
struct MemoryStore {
    state: State,
    pending: Option<Pending>,
    fail_commit: bool,
    leave_journal: bool,
}

impl Store for MemoryStore {
    fn load(&self) -> Result<State> {
        Ok(self.state.clone())
    }
    fn save(&mut self, state: &State) -> Result<()> {
        if self.fail_commit {
            return Err(Error::Invalid("injected state save failure".into()));
        }
        self.state = state.clone();
        Ok(())
    }
    fn load_pending(&self) -> Result<Option<Pending>> {
        Ok(self.pending.clone())
    }
    fn save_pending(&mut self, pending: &Pending) -> Result<()> {
        self.pending = Some(pending.clone());
        Ok(())
    }
    fn clear_pending(&mut self) -> Result<()> {
        if self.leave_journal {
            return Err(Error::Invalid("injected cleanup failure".into()));
        }
        self.pending = None;
        Ok(())
    }
}

#[test]
fn groups_compose_with_applied_definitions_then_restore_the_original_path() -> Result<()> {
    let mut initial = State::default();
    initial.profiles = vec![
        profile(
            "java",
            vec![entry("Path", r"D:\Java;C:\", USER, STRING, Mode::Prepend)],
        ),
        profile(
            "node",
            vec![entry(
                "Path",
                r"d:\java\;D:\Node",
                USER,
                STRING,
                Mode::Append,
            )],
        ),
        profile(
            "proxy",
            vec![entry(
                "HTTP_PROXY",
                "http://127.0.0.1:7890",
                USER,
                STRING,
                Mode::Set,
            )],
        ),
    ];
    let mut environment = Snapshot::default();
    environment.put(variable("Path", r"C:;%ROOT%\bin", USER, EXPAND_STRING));
    environment.put(variable("Path", r"C:\Windows", SYSTEM, STRING));
    let original = environment.clone();
    let mut store = MemoryStore::default();
    let mut state = initial;
    for group in ["java", "node", "proxy"] {
        let plan = set_enabled(&environment, &state, group, true, false)?;
        state = Engine {
            environment: &mut environment,
            store: &mut store,
        }
        .execute(plan, &state)?;
    }
    assert_eq!(
        environment.get("PATH", USER).value,
        r"D:\Java;C:\;C:;%ROOT%\bin;D:\Node"
    );
    assert_eq!(environment.get("PATH", USER).kind, EXPAND_STRING);
    assert_eq!(
        state.owners_of(USER, "path").collect::<Vec<_>>(),
        ["java", "node"]
    );
    state.save_profile_entry(
        "java",
        Some((USER, "Path")),
        entry("Path", r"D:\Java-next", USER, STRING, Mode::Prepend),
    )?;
    assert!(state.remove_profile("java").is_err());
    let plan = prioritize(&environment, &state, "java")?;
    state = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    assert!(environment.get("Path", USER).value.starts_with(r"D:\Java;"));
    assert_eq!(
        state.active_profile_ids().collect::<Vec<_>>(),
        ["node", "proxy", "java"]
    );
    let plan = set_enabled(&environment, &state, "node", false, false)?;
    state = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    assert_eq!(
        environment.get("Path", USER).value,
        r"D:\Java;C:\;C:;%ROOT%\bin"
    );
    let plan = disable_all(&environment, &state, false)?;
    state = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    assert_eq!(environment, original);
    assert_eq!(state.profiles[0].entries[0].value, r"D:\Java-next");
    assert_eq!(state.active_profile_ids().count(), 0);
    Ok(())
}

#[test]
fn batch_moves_both_scopes_with_raw_values_descriptions_and_one_undo() -> Result<()> {
    let mut state = State::default();
    state.profiles.push(profile("target", Vec::new()));
    let mut environment = Snapshot::default();
    let mut store = MemoryStore::default();
    for (scope, kind, value, description) in [
        (USER, EXPAND_STRING, r"%RAW%\原始", "用户说明"),
        (SYSTEM, STRING, "", "系统说明"),
    ] {
        let input = Entry {
            description: Some(description.into()),
            ..entry("SAME", value, scope, kind, Mode::Set)
        };
        let plan = edit(&environment, &state, &input)?;
        state = Engine {
            environment: &mut environment,
            store: &mut store,
        }
        .execute(plan, &state)?;
    }
    let original = environment.clone();
    let requests = [USER, SYSTEM].map(|scope| MoveRequest {
        name: "same".into(),
        source: local(scope),
        target: grouped(scope, "target"),
    });
    let plan = move_batch(&environment, &state, &requests)?;
    let moved = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    assert_eq!(moved.history.len(), state.history.len() + 1);
    assert_eq!(environment.values().count(), 0);
    assert_eq!(
        moved.profiles[0].entries[0].description.as_deref(),
        Some("用户说明")
    );
    assert_eq!(
        moved.profiles[0].entries[1].description.as_deref(),
        Some("系统说明")
    );
    let plan = undo(&environment, &moved, &moved.history[0])?;
    let restored = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &moved)?;
    assert_eq!(environment, original);
    assert_eq!(restored.description(USER, "same"), Some("用户说明"));
    assert_eq!(restored.description(SYSTEM, "same"), Some("系统说明"));
    assert!(restored.profiles[0].entries.is_empty());
    Ok(())
}

struct FailingEnvironment {
    snapshot: Snapshot,
    writes: usize,
    intervenes: bool,
}

impl Environment for FailingEnvironment {
    fn read(&mut self) -> Result<Snapshot> {
        Ok(self.snapshot.clone())
    }
    fn ensure_writable(&mut self, _: &[Scope]) -> Result<()> {
        Ok(())
    }
    fn notify(&mut self) {}
    fn write(&mut self, value: &Variable) -> Result<()> {
        self.writes += 1;
        if self.writes == 2 {
            if self.intervenes {
                self.snapshot.put(variable("A", "external", USER, STRING));
            }
            return Err(Error::Invalid(
                "injected second registry write failure".into(),
            ));
        }
        self.snapshot.put(value.clone());
        Ok(())
    }
}

#[test]
fn failed_writes_preserve_third_party_values_and_a_retryable_journal() -> Result<()> {
    let mut state = State::default();
    state.profiles.push(profile(
        "target",
        vec![
            entry("A", "next A", USER, STRING, Mode::Set),
            entry("B", "next B", USER, STRING, Mode::Set),
        ],
    ));
    let mut snapshot = Snapshot::default();
    snapshot.put(variable("A", "base A", USER, STRING));
    snapshot.put(variable("B", "base B", USER, STRING));
    let mut environment = FailingEnvironment {
        snapshot: snapshot.clone(),
        writes: 0,
        intervenes: true,
    };
    let mut store = MemoryStore::default();
    let plan = set_enabled(&snapshot, &state, "target", true, false)?;
    assert!(
        Engine {
            environment: &mut environment,
            store: &mut store
        }
        .execute(plan, &state)
        .is_err()
    );
    assert_eq!(environment.snapshot.get("A", USER).value, "external");
    assert!(store.load_pending()?.is_some());
    assert!(
        Engine {
            environment: &mut environment,
            store: &mut store
        }
        .recover(&state)
        .is_err()
    );
    assert!(store.load_pending()?.is_some());
    environment
        .snapshot
        .put(variable("A", "next A", USER, STRING));
    let recovered = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .recover(&state)?;
    assert_eq!(environment.snapshot, snapshot);
    assert_eq!(recovered, state);
    assert!(store.load_pending()?.is_none());
    Ok(())
}

#[test]
fn failed_state_save_rolls_back_but_committed_leftover_only_cleans_the_journal() -> Result<()> {
    let mut state = State::default();
    state.profiles.push(profile(
        "target",
        vec![entry("A", "next", USER, STRING, Mode::Set)],
    ));
    let mut environment = Snapshot::default();
    environment.put(variable("A", "base", USER, STRING));
    let mut store = MemoryStore {
        fail_commit: true,
        ..MemoryStore::default()
    };
    let plan = set_enabled(&environment, &state, "target", true, false)?;
    assert!(
        Engine {
            environment: &mut environment,
            store: &mut store
        }
        .execute(plan, &state)
        .is_err()
    );
    assert_eq!(environment.get("A", USER).value, "base");
    assert!(store.load_pending()?.is_none());

    store.fail_commit = false;
    store.leave_journal = true;
    let plan = set_enabled(&environment, &state, "target", true, false)?;
    let committed = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    assert!(store.load_pending()?.is_some());
    store.leave_journal = false;
    Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .clean_committed_journal(&committed)?;
    assert_eq!(environment.get("A", USER).value, "next");
    assert!(store.load_pending()?.is_none());
    Ok(())
}

struct TestDirectory(PathBuf);

impl TestDirectory {
    fn new() -> Result<Self> {
        let path =
            std::env::temp_dir().join(format!("switchenv-migration-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&path)?;
        Ok(Self(path))
    }
}

impl Drop for TestDirectory {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn legacy_format_recovers_applied_value_independently_of_pending_edits() -> Result<()> {
    let temporary = TestDirectory::new()?;
    let legacy = serde_json::json!({
        "Version": 1, "UserSid": "test-sid", "History": [],
        "LocalDescriptions": [{"Key": "0:PATH", "Value": "旧说明"}],
        "Profiles": [{"Id": "legacy", "Name": "旧配置", "Note": "", "Entries": [
            {"Name": "Path", "Value": "new draft", "Scope": 0, "Kind": 2, "Mode": "Append"}
        ]}],
        "Active": {"ProfileId": "legacy", "ProfileName": "旧配置",
            "Original": [{"Name": "Path", "Value": "%ROOT%", "Scope": 0, "Kind": 2, "Exists": true}],
            "Applied": [{"Name": "Path", "Value": "old applied", "Scope": 0, "Kind": 2, "Exists": true}]
        }
    });
    fs::write(temporary.0.join("state.json"), legacy.to_string())?;
    let mut storage = FileStore::open(&temporary.0)?;
    let state = storage.load()?;
    assert_eq!(state.description(USER, "Path"), Some("旧说明"));
    assert_eq!(state.profiles[0].entries[0].value, "new draft");
    let mut environment = Snapshot::default();
    environment.put(variable("Path", "old applied", USER, EXPAND_STRING));
    let plan = disable_all(&environment, &state, false)?;
    let updated = Engine {
        environment: &mut environment,
        store: &mut storage,
    }
    .execute(plan, &state)?;
    assert_eq!(environment.get("PATH", USER).value, "%ROOT%");
    assert_eq!(storage.load()?, updated);
    assert!(temporary.0.join("state.json.bak").exists());
    assert_eq!(fs::read_dir(temporary.0.join("backups"))?.count(), 1);
    let wire: serde_json::Value =
        serde_json::from_slice(&fs::read(temporary.0.join("state.json"))?)?;
    assert_eq!(wire["Version"], 2);
    assert_eq!(wire["ActiveGroups"], serde_json::json!([]));
    assert_eq!(
        wire["History"][0]["BeforeGroups"][0]["Entries"][0]["Value"],
        "old applied"
    );
    assert_eq!(wire["LocalDescriptions"][0]["Value"], "旧说明");
    Ok(())
}

#[test]
fn v2_roundtrip_keeps_descriptions_and_export_contains_only_profile_definitions() -> Result<()> {
    let temporary = TestDirectory::new()?;
    let mut storage = FileStore::open(&temporary.0)?;
    let mut environment = Snapshot::default();
    let mut state = State::default();
    state.profiles.push(profile(
        "target",
        vec![entry(
            "Path",
            "profile value",
            USER,
            EXPAND_STRING,
            Mode::Set,
        )],
    ));
    let input = Entry {
        description: Some("描述".into()),
        ..entry("same", "", USER, STRING, Mode::Set)
    };
    let plan = edit(&environment, &state, &input)?;
    state = Engine {
        environment: &mut environment,
        store: &mut storage,
    }
    .execute(plan, &state)?;
    let plan = set_enabled(&environment, &state, "target", true, false)?;
    state = Engine {
        environment: &mut environment,
        store: &mut storage,
    }
    .execute(plan, &state)?;
    assert_eq!(storage.load()?, state);
    let exported = temporary.0.join("switchenv-profiles.json");
    storage.export_profiles(&exported, &state)?;
    let imported = storage.import_profiles(Path::new(&exported), &State::default())?;
    assert_eq!(imported.profiles[0].entries, state.profiles[0].entries);
    assert_ne!(imported.profiles[0].id, state.profiles[0].id);
    assert_eq!(imported.active_profile_ids().count(), 0);
    assert!(imported.history.is_empty());
    assert_eq!(imported.description(USER, "SAME"), None);
    Ok(())
}

#[test]
fn windows_invariant_keys_do_not_merge_distinct_legacy_names() {
    let mut values = Snapshot::default();
    for name in ["I", "ı", "S", "ſ", "σ", "ς", "Αᾼ"] {
        values.put(variable(name, name, USER, STRING));
    }
    assert_eq!(values.values().count(), 7);
    assert_eq!(values.get("i", USER).value, "I");
    assert_eq!(values.get("Σ", USER).value, "σ");
    assert_eq!(values.get("αᾳ", USER).value, "Αᾼ");
}

#[test]
fn safety_write_guard_excludes_another_instance_and_releases_after_drop() -> Result<()> {
    let temporary = TestDirectory::new()?;
    let first = FileStore::open(&temporary.0)?;
    let other = FileStore::open(&temporary.0)?;
    let lock = first.lock_writes()?;
    assert!(matches!(other.lock_writes(), Err(Error::Conflict(_))));
    drop(lock);
    let _next = other.lock_writes()?;
    Ok(())
}

#[test]
fn safety_recovery_refuses_to_confirm_a_replaced_journal() -> Result<()> {
    let mut environment = Snapshot::default();
    let initial = State::default();
    let mut store = MemoryStore::default();
    let plan = edit(
        &environment,
        &initial,
        &entry("DEMO_A", "new", USER, STRING, Mode::Set),
    )?;
    let next = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &initial)?;
    store.pending = Some(Pending {
        transaction: next.history[0].clone(),
        before_state: initial.clone(),
    });
    store.state = initial.clone();
    let preview = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .preview_recovery(&initial)?
    .unwrap();
    store
        .pending
        .as_mut()
        .unwrap()
        .transaction
        .id
        .push_str("-replaced");
    let result = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .recover_confirmed(&initial, preview);
    assert!(matches!(result, Err(Error::Conflict(_))));
    assert_eq!(environment.get("DEMO_A", USER).value, "new");
    assert!(store.pending.is_some());
    Ok(())
}

#[test]
fn safety_equal_value_ownership_is_meaningful_even_with_no_registry_writes() -> Result<()> {
    let mut state = State::default();
    state.profiles.push(profile(
        "group",
        vec![entry("LANG", "same", USER, STRING, Mode::Set)],
    ));
    let mut environment = Snapshot::default();
    environment.put(variable("LANG", "same", USER, STRING));
    let mut store = MemoryStore::default();
    let plan = set_enabled(&environment, &state, "group", true, false)?;
    assert!(plan.changes.is_empty() && plan.has_effect());
    let mut next = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &state)?;
    let prior_id = next.history[0].id.clone();
    let mut empty = serde_json::to_value(&next.history[0])?;
    empty["Id"] = "legacy-noop".into();
    empty["BeforeGroups"] = empty["AfterGroups"].clone();
    next.history.insert(0, serde_json::from_value(empty)?);
    assert_eq!(next.latest_change().unwrap().id, prior_id);
    let undo_plan = undo(&environment, &next, next.latest_change().unwrap())?;
    assert!(undo_plan.changes.is_empty() && undo_plan.has_effect());
    let reverted = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(undo_plan, &next)?;
    assert_eq!(reverted.active_profile_ids().count(), 0);
    Ok(())
}

#[test]
#[ignore = "run test-rust-store-compat.ps1 to produce the fixture with C# 0.2.3"]
fn real_csharp_roundtrip() -> Result<()> {
    let dir = PathBuf::from(
        std::env::var_os("SWITCHENV_LEGACY_WIRE_FIXTURE").expect("C# fixture directory"),
    );
    let mut store = FileStore::open(&dir)?;
    let mut environment = Snapshot::default();
    environment.put(variable("Path", "uncommitted", USER, EXPAND_STRING));
    let state = store.load()?;
    let recovered = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .recover(&state)?;
    assert_eq!(environment.get("PATH", USER).value, "old applied");
    let plan = disable_all(&environment, &recovered, false)?;
    let disabled = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &recovered)?;
    assert_eq!(environment.get("PATH", USER).value, r"%BASE%\bin");
    let plan = undo(&environment, &disabled, &disabled.history[0])?;
    let restored = Engine {
        environment: &mut environment,
        store: &mut store,
    }
    .execute(plan, &disabled)?;
    assert_eq!(environment.get("PATH", USER).value, "old applied");
    store.save_pending(&Pending {
        transaction: restored.history[0].clone(),
        before_state: disabled,
    })?;
    store.export_profiles(&dir.join("switchenv-profiles.json"), &restored)?;
    Ok(())
}
