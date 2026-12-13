use std::path::Path;

use crate::domain::{Error, Pending, Plan, Result, Snapshot, State};
use crate::engine::{Engine, Environment, Recovery, Store};
use crate::store::FileStore;

pub(super) struct Session {
    environment: Box<dyn Environment>,
    store: FileStore,
    pub(super) state: State,
    pub(super) snapshot: Snapshot,
    pub(super) pending: Option<Pending>,
    pub(super) demo: bool,
}

impl Session {
    pub(super) fn open(
        store: FileStore,
        mut environment: Box<dyn Environment>,
        demo: bool,
    ) -> Result<Self> {
        let state = store.load()?;
        let snapshot = environment.read()?;
        let mut session = Self {
            environment,
            store,
            state,
            snapshot,
            pending: None,
            demo,
        };
        Engine {
            environment: session.environment.as_mut(),
            store: &mut session.store,
        }
        .clean_committed_journal(&session.state)?;
        session.pending = session.store.load_pending()?;
        Ok(session)
    }

    pub(super) fn refresh(&mut self) -> Result<()> {
        self.snapshot = self.environment.read()?;
        self.pending = self.store.load_pending()?;
        Ok(())
    }

    pub(super) fn reload(&mut self) -> Result<()> {
        let state = self.store.load()?;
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
        let _guard = self.store.lock_writes()?;
        self.store.require_current(&self.state)?;
        if self.store.load_pending()?.is_some() {
            return Err(Error::Pending);
        }
        let mut next = self.state.clone();
        let result = edit(&mut next)?;
        self.store.require_current(&self.state)?;
        self.store.save(&next)?;
        self.state = next;
        Ok(result)
    }

    pub(super) fn import_profiles(&mut self, path: &Path) -> Result<usize> {
        let imported = self.store.import_profiles(path, &self.state)?;
        let count = imported.profiles.len() - self.state.profiles.len();
        self.update_state(|state| {
            *state = imported;
            Ok(count)
        })
    }

    pub(super) fn export_profiles(&self, path: &Path) -> Result<()> {
        self.store.export_profiles(path, &self.state)
    }

    pub(super) fn execute(&mut self, plan: Plan) -> Result<()> {
        let result = Engine {
            environment: self.environment.as_mut(),
            store: &mut self.store,
        }
        .execute(plan, &self.state);
        self.finish(result)
    }

    pub(super) fn preview_recovery(&mut self) -> Result<Option<Recovery>> {
        Engine {
            environment: self.environment.as_mut(),
            store: &mut self.store,
        }
        .preview_recovery(&self.state)
    }

    pub(super) fn recover(&mut self, recovery: Recovery) -> Result<()> {
        let result = Engine {
            environment: self.environment.as_mut(),
            store: &mut self.store,
        }
        .recover_confirmed(&self.state, recovery);
        self.finish(result)
    }

    fn finish(&mut self, result: Result<State>) -> Result<()> {
        match result {
            Ok(state) => {
                self.state = state;
                self.refresh()
            }
            Err(error) => {
                let _ = self.refresh();
                Err(error)
            }
        }
    }
}
