use std::collections::{BTreeMap, BTreeSet};

use crate::domain::{
    Change, DescriptionChange, Entry, Error, History, Mode, Pending, Plan, ProfileEntryChange,
    Result, Scope, Snapshot, State, Variable, conflict, invalid, same_groups,
};

pub trait Environment {
    /// An optional short-lived delegate for this confirmed transaction only.
    fn for_commit(&self, _changes: &[Change]) -> Result<Option<Box<dyn Environment>>> {
        Ok(None)
    }
    fn read(&mut self) -> Result<Snapshot>;
    fn read_value(&mut self, name: &str, scope: Scope) -> Result<Variable> {
        Ok(self.read()?.get(name, scope))
    }
    fn ensure_writable(&mut self, scopes: &[Scope]) -> Result<()>;
    fn write(&mut self, value: &Variable) -> Result<()>;
    fn flush(&mut self, _scopes: &[Scope]) -> Result<()> {
        Ok(())
    }
    fn notify(&mut self);
}

impl Environment for Snapshot {
    fn read(&mut self) -> Result<Snapshot> {
        Ok(self.clone())
    }
    fn read_value(&mut self, name: &str, scope: Scope) -> Result<Variable> {
        Ok(self.get(name, scope))
    }
    fn ensure_writable(&mut self, _: &[Scope]) -> Result<()> {
        Ok(())
    }
    fn write(&mut self, value: &Variable) -> Result<()> {
        self.put(value.clone());
        Ok(())
    }
    fn notify(&mut self) {}
}

pub trait Store {
    /// Hold the guard across journal creation, environment writes and commit or rollback.
    /// In-memory stores already have an exclusive mutable borrow.
    fn lock_writes(&self) -> Result<impl Sized + use<Self>> {
        Ok(())
    }
    fn require_current(&self, _expected: &State) -> Result<()> {
        Ok(())
    }
    fn load(&self) -> Result<State>;
    fn save(&mut self, state: &State) -> Result<()>;
    fn load_pending(&self) -> Result<Option<Pending>>;
    fn save_pending(&mut self, pending: &Pending) -> Result<()>;
    fn clear_pending(&mut self) -> Result<()>;
}

pub struct Engine<'a, E: ?Sized, S> {
    pub environment: &'a mut E,
    pub store: &'a mut S,
}

impl<E: Environment + ?Sized, S: Store> Engine<'_, E, S> {
    pub fn execute(&mut self, plan: Plan, state: &State) -> Result<State> {
        let _guard = self.store.lock_writes()?;
        self.store.require_current(state)?;
        if self.store.load_pending()?.is_some() {
            return Err(Error::Pending);
        }
        if !same_groups(state.groups(), &plan.before_groups) {
            return Err(conflict("预览后启用的配置组发生了变化，请重新预览。"));
        }
        ProfileEntryChange::validate_all(&plan.profile_changes, state)?;
        DescriptionChange::validate_all(&plan.description_changes, state)?;
        if !plan.has_effect() {
            return Ok(state.clone());
        }
        for change in &plan.changes {
            validate_change(change)?;
        }
        let scopes = scopes_of(&plan.changes);
        self.environment.ensure_writable(&scopes)?;
        let current = self.environment.read()?;
        for condition in &plan.preconditions {
            require_actual(&current, condition)?;
        }

        let mut after_conditions: BTreeMap<_, _> = plan
            .preconditions
            .into_iter()
            .map(|value| (value.key(), value))
            .collect();
        for change in &plan.changes {
            after_conditions.insert(change.after.key(), change.after.clone());
        }
        let history = History {
            id: uuid::Uuid::new_v4().simple().to_string(),
            label: plan.label,
            time: chrono::Local::now().format("%Y-%m-%d %H:%M:%S").to_string(),
            changes: plan.changes,
            before_lease: None,
            after_lease: None,
            before_groups: Some(plan.before_groups),
            after_groups: Some(plan.next_groups.clone()),
            composition_note: plan.composition_note,
            after_conditions: Some(after_conditions.into_values().collect()),
            profile_changes: (!plan.profile_changes.is_empty()).then_some(plan.profile_changes),
            description_changes: (!plan.description_changes.is_empty())
                .then_some(plan.description_changes),
        };
        let mut next = state.clone();
        next.assign_groups(plan.next_groups);
        ProfileEntryChange::apply_all(
            history.profile_changes.as_deref().unwrap_or_default(),
            &mut next,
        )?;
        DescriptionChange::apply_all(
            history.description_changes.as_deref().unwrap_or_default(),
            &mut next,
        );
        next.history.insert(0, history.clone());
        next.history.truncate(100);
        let journal = Pending {
            transaction: history.clone(),
            before_state: state.clone(),
        };
        self.store.save_pending(&journal)?;

        let mut attempted = Vec::new();
        let commit = (|| {
            for change in &history.changes {
                self.require_value(&change.before)?;
                attempted.push(change);
                self.environment.write(&change.after)?;
            }
            self.environment.flush(&scopes)?;
            let verified = self.environment.read()?;
            for expected in history.after_conditions.as_deref().unwrap_or_default() {
                require_actual(&verified, expected)?;
            }
            self.store.require_current(state)?;
            if self.store.load_pending()?.as_ref() != Some(&journal) {
                return Err(conflict("保存期间事务日志已变化，请核对恢复记录。"));
            }
            self.store.save(&next)
        })();

        if let Err(source) = commit {
            let mut restored = true;
            for change in attempted.into_iter().rev() {
                if self.rollback_change(change).is_err() {
                    restored = false;
                }
            }
            if self.environment.flush(&scopes).is_err() {
                restored = false;
            }
            if restored {
                restored = self
                    .store
                    .load_pending()
                    .is_ok_and(|record| record.as_ref() == Some(&journal))
                    && self.store.clear_pending().is_ok();
            }
            self.environment.notify();
            let recovery = if restored {
                "此次修改已回滚。"
            } else {
                "部分修改未能回滚。已保留恢复记录，请执行恢复。"
            };
            return Err(Error::Execution {
                source: Box::new(source),
                recovery,
            });
        }
        // A persisted history ID makes a leftover journal safe to clean on the next startup.
        if self
            .store
            .load_pending()
            .is_ok_and(|record| record.as_ref() == Some(&journal))
        {
            let _ = self.store.clear_pending();
        }
        self.environment.notify();
        Ok(next)
    }

    pub fn clean_committed_journal(&mut self, state: &State) -> Result<()> {
        let _guard = self.store.lock_writes()?;
        self.store.require_current(state)?;
        if let Some(pending) = self.store.load_pending()?
            && state
                .history
                .iter()
                .any(|item| item.id == pending.transaction.id)
        {
            self.store.clear_pending()?;
        }
        Ok(())
    }

    pub fn preview_recovery(&mut self, state: &State) -> Result<Option<Recovery>> {
        self.store.require_current(state)?;
        let Some(pending) = self.store.load_pending()? else {
            return Ok(None);
        };
        if state
            .history
            .iter()
            .any(|item| item.id == pending.transaction.id)
        {
            return Ok(Some(Recovery {
                plan: Plan {
                    label: "清理已提交事务的残留记录".into(),
                    ..Plan::default()
                },
                pending,
                committed: true,
            }));
        }
        let mut before = pending.before_state.clone();
        before.normalize()?;
        if &before != state {
            return Err(conflict(
                "当前配置与未完成事务的恢复基准不一致，请核对备份。",
            ));
        }
        let snapshot = self.environment.read()?;
        let mut plan = Plan {
            label: format!("恢复未完成的修改 · {}", pending.transaction.label),
            ..Plan::default()
        };
        let mut seen = BTreeSet::new();
        for change in pending.transaction.changes.iter().rev() {
            validate_change(change)?;
            if !seen.insert(change.before.key()) {
                return Err(invalid("恢复记录包含重复变量。"));
            }
            let actual = snapshot.get(&change.after.name, change.after.scope);
            if !actual.same_value(&change.before) {
                if !actual.same_value(&change.after) {
                    return Err(conflict(format!(
                        "{} 已被其他软件修改，恢复记录已保留。",
                        actual.name
                    )));
                }
                plan.changes.push(Change {
                    before: actual.clone(),
                    after: change.before.clone(),
                });
            }
            // A key already restored at preview time must stay untouched.
            plan.preconditions.push(actual);
        }
        Ok(Some(Recovery {
            plan,
            pending,
            committed: false,
        }))
    }

    pub fn recover_confirmed(&mut self, state: &State, recovery: Recovery) -> Result<State> {
        let _guard = self.store.lock_writes()?;
        self.store.require_current(state)?;
        let Recovery {
            plan,
            pending,
            committed,
        } = recovery;
        if self.store.load_pending()?.as_ref() != Some(&pending) {
            return Err(conflict("恢复记录已变化，请重新预览。"));
        }
        if committed {
            if !state
                .history
                .iter()
                .any(|item| item.id == pending.transaction.id)
            {
                return Err(conflict("事务提交状态已变化，请重新预览。"));
            }
            self.store.clear_pending()?;
            return Ok(state.clone());
        }
        let mut before = pending.before_state.clone();
        before.normalize()?;
        if &before != state {
            return Err(conflict("恢复基准已变化，请重新预览。"));
        }
        let snapshot = self.environment.read()?;
        for value in &plan.preconditions {
            require_actual(&snapshot, value)?;
        }
        let scopes = scopes_of(&plan.changes);
        self.environment.ensure_writable(&scopes)?;
        for change in &plan.changes {
            self.require_value(&change.before)?;
            self.environment.write(&change.after)?;
        }
        self.environment.flush(&scopes)?;
        let verified = self.environment.read()?;
        for change in &pending.transaction.changes {
            require_actual(&verified, &change.before)?;
        }
        self.store.require_current(state)?;
        if self.store.load_pending()?.as_ref() != Some(&pending) {
            return Err(conflict("恢复记录已变化，已保留记录供重新预览。"));
        }
        self.store.save(&before)?;
        self.store.clear_pending()?;
        self.environment.notify();
        Ok(before)
    }

    pub fn recover(&mut self, state: &State) -> Result<State> {
        match self.preview_recovery(state)? {
            Some(recovery) => self.recover_confirmed(state, recovery),
            None => Ok(state.clone()),
        }
    }

    fn require_value(&mut self, expected: &Variable) -> Result<()> {
        let actual = self
            .environment
            .read_value(&expected.name, expected.scope)?;
        if !actual.same_value(expected) {
            return Err(conflict(format!(
                "{} 的环境值发生了变化，请重新预览。",
                expected.name
            )));
        }
        Ok(())
    }

    fn rollback_change(&mut self, change: &Change) -> Result<()> {
        let actual = self
            .environment
            .read_value(&change.after.name, change.after.scope)?;
        if actual.same_value(&change.after) {
            self.environment.write(&change.before)?;
        } else if !actual.same_value(&change.before) {
            return Err(conflict(format!(
                "{} 已被其他软件修改，恢复记录已保留。",
                change.after.name
            )));
        }
        Ok(())
    }
}

/// The UI only borrows the display plan. Confirmation consumes the exact journal
/// and preconditions captured for it.
#[derive(Debug)]
pub struct Recovery {
    plan: Plan,
    pending: Pending,
    committed: bool,
}

impl Recovery {
    pub fn plan(&self) -> &Plan {
        &self.plan
    }
}

pub(crate) fn validate_change(change: &Change) -> Result<()> {
    if change.before.key() != change.after.key() {
        return Err(invalid("修改前后必须是同一变量。"));
    }
    let after = &change.after;
    Entry {
        name: after.name.clone(),
        value: if after.exists {
            after.value.clone()
        } else {
            String::new()
        },
        scope: after.scope,
        kind: after.kind,
        mode: if after.exists {
            Mode::Set
        } else {
            Mode::Delete
        },
        description: None,
    }
    .validate()?;
    change.before.require_string()
}

fn scopes_of(changes: &[Change]) -> Vec<Scope> {
    changes
        .iter()
        .map(|change| change.after.scope)
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect()
}

fn require_actual(current: &Snapshot, expected: &Variable) -> Result<()> {
    if !current
        .get(&expected.name, expected.scope)
        .same_value(expected)
    {
        return Err(conflict(format!(
            "{} 的环境值发生了变化，请重新预览。",
            expected.name
        )));
    }
    Ok(())
}
