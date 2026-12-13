use std::path::Path;
use std::sync::{Arc, Mutex, MutexGuard, mpsc};
use std::thread;

use cpui::Waker;

use crate::domain::{Error, Pending, Plan, Result, Snapshot, State, invalid};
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
        let result = match change {
            Commit::Apply(plan) => self.engine().execute(plan, state),
            Commit::Recover(recovery) => self.engine().recover_confirmed(state, *recovery),
        };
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
        backend.engine().clean_committed_journal(&state)?;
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

    pub(super) fn export_profiles(&self, path: &Path) -> Result<()> {
        self.backend()?.store.export_profiles(path, &self.state)
    }

    pub(super) fn preview_recovery(&mut self) -> Result<Option<Recovery>> {
        self.backend()?.engine().preview_recovery(&self.state)
    }

    pub(super) fn busy(&self) -> bool {
        self.running.is_some()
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
        self.running = Some(Running { label, receiver });
        Ok("正在应用修改…".into())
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
