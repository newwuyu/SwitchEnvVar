use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;
use std::time::Instant;

use cpui::Waker;

use crate::domain::{Error, Pending, Plan, Profile, Result, Snapshot, State, invalid};
use crate::engine::{Engine, Environment, Recovery, Store};
use crate::store::FileStore;

pub(super) enum Commit {
    Apply(Plan),
    Recover(Box<Recovery>),
}

struct Backend {
    environment: Box<dyn Environment + Send>,
    store: FileStore,
}

impl Backend {
    fn engine(&mut self) -> Engine<'_, dyn Environment + Send, FileStore> {
        Engine {
            environment: self.environment.as_mut(),
            store: &mut self.store,
        }
    }

    fn commit(&mut self, change: Commit, state: &State) -> Completion {
        let result = (|| {
            let plan = match &change {
                Commit::Apply(plan) => plan,
                Commit::Recover(recovery) => recovery.plan(),
            };
            // No registry or journal write precedes consent; the engine rechecks
            // every precondition after the user has answered the prompt.
            let mut delegate = self.environment.for_commit(&plan.changes)?;
            let mut engine = Engine {
                environment: match delegate.as_mut() {
                    Some(env) => env.as_mut() as &mut dyn Environment,
                    None => self.environment.as_mut() as &mut dyn Environment,
                },
                store: &mut self.store,
            };
            match change {
                Commit::Apply(plan) => engine.execute(plan, state),
                Commit::Recover(recovery) => engine.recover_confirmed(state, *recovery),
            }
        })();
        Completion {
            result,
            snapshot: self.environment.read(),
            pending: self.store.load_pending(),
        }
    }
}

struct Completion {
    result: Result<State>,
    snapshot: Result<Snapshot>,
    pending: Result<Option<Pending>>,
}

struct Running {
    label: String,
    progress: String,
    started: Instant,
    receiver: mpsc::Receiver<Completion>,
}

pub(super) struct Session {
    backend: Arc<Mutex<Backend>>,
    running: Option<Running>,
    pub(super) state: State,
    pub(super) snapshot: Snapshot,
    pub(super) pending: Option<Pending>,
    pub(super) demo: bool,
}

impl Session {
    pub(super) fn open(
        store: FileStore,
        environment: Box<dyn Environment + Send>,
        demo: bool,
    ) -> Result<Self> {
        let mut backend = Backend { environment, store };
        let state = backend.store.load()?;
        let snapshot = backend.environment.read()?;
        if backend.store.load_pending()?.is_some() {
            backend.engine().clean_committed_journal(&state)?;
        }
        let pending = backend.store.load_pending()?;
        Ok(Self {
            backend: Arc::new(Mutex::new(backend)),
            running: None,
            state,
            snapshot,
            pending,
            demo,
        })
    }

    fn backend(&self) -> Result<MutexGuard<'_, Backend>> {
        if self.busy() {
            return Err(invalid("正在保存，请稍后再试。"));
        }
        self.backend
            .try_lock()
            .map_err(|_| invalid("无法访问当前会话，请重新启动。"))
    }

    pub(super) fn refresh(&mut self) -> Result<()> {
        let (snapshot, pending) = {
            let mut backend = self.backend()?;
            (backend.environment.read()?, backend.store.load_pending()?)
        };
        self.snapshot = snapshot;
        self.pending = pending;
        Ok(())
    }

    #[cfg(feature = "windows-integration")]
    pub(super) fn set_admin_preference(&self, prior: bool, enabled: bool) -> Result<()> {
        use crate::store::Preferences;
        self.backend()?.store.save_preferences(
            Preferences {
                always_admin: prior,
            },
            Preferences {
                always_admin: enabled,
            },
        )
    }

    pub(super) fn reload(&mut self) -> Result<()> {
        let state = self.backend()?.store.load()?;
        if state.user_sid != self.state.user_sid {
            return Err(crate::domain::conflict(
                "配置所属账号已发生变化，无法重新加载。",
            ));
        }
        self.refresh()?;
        self.state = state;
        Ok(())
    }

    pub(super) fn update_state<T>(
        &mut self,
        edit: impl FnOnce(&mut State) -> Result<T>,
    ) -> Result<T> {
        let mut backend = self.backend()?;
        let store = &mut backend.store;
        let _guard = store.lock_writes()?;
        store.require_current(&self.state)?;
        if store.load_pending()?.is_some() {
            return Err(Error::Pending);
        }
        let mut next = self.state.clone();
        let result = edit(&mut next)?;
        store.require_current(&self.state)?;
        store.save(&next)?;
        drop(backend);
        self.state = next;
        Ok(result)
    }

    pub(super) fn import_profiles(&mut self, path: &Path) -> Result<usize> {
        let imported = self.backend()?.store.import_profiles(path, &self.state)?;
        let count = imported.profiles.len() - self.state.profiles.len();
        self.update_state(|state| {
            *state = imported;
            Ok(count)
        })
    }

    pub(super) fn export_selection(&self, path: &Path, profiles: Vec<Profile>) -> Result<()> {
        self.backend()?.store.export_selection(path, profiles)
    }

    pub(super) fn preview_recovery(&mut self) -> Result<Option<Recovery>> {
        self.backend()?.engine().preview_recovery(&self.state)
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
    }

    pub(super) fn progress(&self) -> Option<(&str, Instant)> {
        self.running
            .as_ref()
            .map(|job| (job.progress.as_str(), job.started))
    }

    pub(super) fn submit(&mut self, change: Commit, waker: Waker) -> Result<String> {
        if self.busy() {
            return Err(invalid("正在保存，请稍后再试。"));
        }
        let label = match &change {
            Commit::Apply(plan) => format!("已保存 · {}", plan.label),
            Commit::Recover(_) => "已处理未完成的修改".into(),
        };
        if self.demo {
            let completion = self.backend()?.commit(change, &self.state);
            return self.finish(completion, label);
        }
        let progress = match &change {
            Commit::Apply(plan) => format!("正在{}…", plan.label),
            Commit::Recover(_) => "正在恢复未完成的修改…".into(),
        };
        let backend = Arc::clone(&self.backend);
        let state = self.state.clone();
        let (sender, receiver) = mpsc::channel();
        thread::Builder::new()
            .name("environment-commit".into())
            .spawn(move || {
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    backend
                        .lock()
                        .ok()
                        .map(|mut backend| backend.commit(change, &state))
                }));
                if let Ok(Some(result)) = result {
                    let _ = sender.send(result);
                }
                drop(sender);
                waker.wake();
            })?;
        self.running = Some(Running {
            label,
            progress,
            started: Instant::now(),
            receiver,
        });
        // The sidebar owns progress. The page only shows the final outcome.
        Ok(String::new())
    }

    pub(super) fn poll(&mut self) -> Option<Result<String>> {
        let running = self.running.as_ref()?;
        match running.receiver.try_recv() {
            Ok(completion) => {
                let label = self.running.take()?.label;
                Some(self.finish(completion, label))
            }
            Err(mpsc::TryRecvError::Empty) => None,
            Err(mpsc::TryRecvError::Disconnected) => {
                self.running = None;
                Some(Err(invalid("保存线程已退出，请重启并检查恢复记录。")))
            }
        }
    }

    fn finish(&mut self, completion: Completion, label: String) -> Result<String> {
        let refresh = completion.snapshot.map(|snapshot| self.snapshot = snapshot);
        let journal = completion.pending.map(|pending| self.pending = pending);
        self.state = completion.result?;
        refresh?;
        journal?;
        Ok(label)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::{Change, STRING, SYSTEM, Scope, USER, Variable};
    use std::sync::atomic::{AtomicUsize, Ordering};
    struct Deny(Arc<AtomicUsize>);
    impl Environment for Deny {
        fn read(&mut self) -> Result<Snapshot> {
            Ok(Snapshot::default())
        }
        fn for_commit(&self, changes: &[Change]) -> Result<Option<Box<dyn Environment>>> {
            assert!(changes.iter().any(|c| c.after.scope == SYSTEM));
            self.0.fetch_add(1, Ordering::Relaxed);
            Err(invalid("已取消管理员确认"))
        }
        fn ensure_writable(&mut self, _: &[Scope]) -> Result<()> {
            panic!("no writes before consent")
        }
        fn write(&mut self, _: &Variable) -> Result<()> {
            panic!("no partial user write")
        }
        fn notify(&mut self) {
            panic!("no environment broadcast on cancellation")
        }
    }
    #[test]
    fn cancelling_a_mixed_batch_leaves_state_registry_and_journal_untouched() {
        let dir = std::env::temp_dir().join(format!("switchenv-cancel-{}", uuid::Uuid::new_v4()));
        let count = Arc::new(AtomicUsize::new(0));
        let mut backend = Backend {
            environment: Box::new(Deny(count.clone())),
            store: FileStore::open(&dir).unwrap(),
        };
        let state = State::default();
        backend.store.save(&state).unwrap();
        let mut plan = Plan::default();
        for scope in [USER, SYSTEM] {
            plan.changes.push(Change {
                before: Variable::missing("TEST", scope),
                after: Variable {
                    name: "TEST".into(),
                    scope,
                    kind: STRING,
                    value: "changed".into(),
                    exists: true,
                },
            });
        }
        let outcome = backend.commit(Commit::Apply(plan), &state);
        assert!(outcome.result.unwrap_err().to_string().contains("取消"));
        assert_eq!(count.load(Ordering::Relaxed), 1);
        assert!(outcome.pending.unwrap().is_none());
        assert_eq!(backend.store.load().unwrap(), state);
        assert!(!dir.join("backups").exists());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
