use std::collections::{BTreeMap, BTreeSet};

use crate::domain::{
    Change, DescriptionChange, Entry, Error, History, Mode, Pending, Plan, ProfileEntryChange,
    Result, Scope, Snapshot, State, Variable, conflict, invalid, same_groups,
};

pub trait Environment {
    fn read(&mut self) -> Result<Snapshot>;
    fn ensure_writable(&mut self, scopes: &[Scope]) -> Result<()>;
    fn write(&mut self, value: &Variable) -> Result<()>;
    fn notify(&mut self);
}

impl Environment for Snapshot {
    fn read(&mut self) -> Result<Snapshot> {
        Ok(self.clone())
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
        if self.store.load_pending()?.is_some() {
            return Err(Error::Pending);
        }
        if !same_groups(state.groups(), &plan.before_groups) {
            return Err(conflict("预览后启用的配置组发生了变化，请重新预览。"));
        }
        ProfileEntryChange::validate_all(&plan.profile_changes, state)?;
        DescriptionChange::validate_all(&plan.description_changes, state)?;
        for change in &plan.changes {
            validate_change(change)?;
        }
        self.environment
            .ensure_writable(&scopes_of(&plan.changes))?;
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
        self.store.save_pending(&Pending {
            transaction: history.clone(),
            before_state: state.clone(),
        })?;

        let mut attempted = Vec::new();
        let commit = (|| {
            for change in &history.changes {
                require_actual(&self.environment.read()?, &change.before)?;
                attempted.push(change);
                self.environment.write(&change.after)?;
            }
            let verified = self.environment.read()?;
            for expected in history.after_conditions.as_deref().unwrap_or_default() {
                require_actual(&verified, expected)?;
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
            if restored {
                restored = self.store.clear_pending().is_ok();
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
        let _ = self.store.clear_pending();
        self.environment.notify();
        Ok(next)
    }

    pub fn clean_committed_journal(&mut self, state: &State) -> Result<()> {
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

    pub fn recover(&mut self, state: &State) -> Result<State> {
        let Some(pending) = self.store.load_pending()? else {
            return Ok(state.clone());
        };
        if state
            .history
            .iter()
            .any(|item| item.id == pending.transaction.id)
        {
            self.store.clear_pending()?;
            return Ok(state.clone());
        }
        let mut before = pending.before_state;
        before.normalize()?;
        let changes = pending.transaction.changes;
        for change in &changes {
            validate_change(change)?;
        }
        self.environment.ensure_writable(&scopes_of(&changes))?;
        for change in changes.iter().rev() {
            self.rollback_change(change)?;
        }
        self.store.save(&before)?;
        self.store.clear_pending()?;
        self.environment.notify();
        Ok(before)
    }

    fn rollback_change(&mut self, change: &Change) -> Result<()> {
        let actual = self
            .environment
            .read()?
            .get(&change.after.name, change.after.scope);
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

fn validate_change(change: &Change) -> Result<()> {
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
