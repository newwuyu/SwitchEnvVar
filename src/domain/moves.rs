use super::groups::{foundation, owners, reconcile, resolve};
use super::*;

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Location {
    pub profile_id: Option<String>,
    pub scope: Scope,
}

impl Location {
    fn profile<'a>(&self, state: &'a State) -> Result<Option<&'a Profile>> {
        self.profile_id
            .as_deref()
            .filter(|id| !id.is_empty())
            .map(|id| state.profile(id))
            .transpose()
    }

    fn key(&self, name: &str) -> (Option<&str>, Key) {
        (
            self.profile_id.as_deref().filter(|id| !id.is_empty()),
            Key::new(self.scope, name),
        )
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct MoveRequest {
    pub name: String,
    pub source: Location,
    pub target: Location,
}

fn move_one(current: &Snapshot, state: &State, request: &MoveRequest) -> Result<Plan> {
    let source = request.source.profile(state)?;
    let target = request.target.profile(state)?;
    let source_key = Key::new(request.source.scope, &request.name);
    let target_key = Key::new(request.target.scope, &request.name);
    let entry = if let Some(profile) = source {
        profile
            .entries
            .iter()
            .find(|entry| entry.key() == source_key)
            .cloned()
            .ok_or_else(|| conflict("来源配置组中的变量已不存在，请刷新后重新选择。"))?
    } else {
        let raw = current.get(&request.name, request.source.scope);
        if !raw.exists {
            return Err(conflict("来源变量已不存在，请刷新后重新选择。"));
        }
        raw.require_string()?;
        Entry {
            description: state.description(raw.scope, &raw.name).map(str::to_owned),
            name: raw.name,
            value: raw.value,
            scope: raw.scope,
            kind: raw.kind,
            mode: Mode::Set,
        }
    };
    entry.validate()?;
    let moved = Entry {
        scope: request.target.scope,
        ..entry.clone()
    };
    moved.validate()?;
    let label = format!(
        "移动 · {} → {}（{}）",
        entry.name,
        target.map_or("本机", |profile| &profile.name),
        scope_label(moved.scope)
    );
    let mut groups = state.groups().to_vec();
    let mut baseline = foundation(current, &groups);
    let mut touched = BTreeSet::new();
    let mut changes = Vec::new();

    if let Some(profile) = source {
        changes.push(ProfileEntryChange {
            profile_id: profile.id.clone(),
            profile_name: profile.name.clone(),
            before: Some(entry.clone()),
            after: None,
        });
        if let Some(entries) = active_entries(&mut groups, &profile.id) {
            let count = entries.len();
            entries.retain(|old| old.key() != source_key);
            if entries.len() != count {
                touched.insert(source_key.clone());
            }
        }
    } else {
        if owners(&groups, &source_key).next().is_some() {
            return Err(invalid("此变量由配置组管理。请在配置组页面移动。"));
        }
        touched.insert(source_key);
        baseline.put(Variable::missing(&entry.name, entry.scope));
    }

    if let Some(profile) = target {
        let before = profile.entries.iter().find(|old| old.key() == target_key);
        if !same_entry(before, Some(&moved)) {
            changes.push(ProfileEntryChange {
                profile_id: profile.id.clone(),
                profile_name: profile.name.clone(),
                before: before.cloned(),
                after: Some(moved.clone()),
            });
        }
        if let Some(entries) = active_entries(&mut groups, &profile.id) {
            if let Some(existing) = entries.iter_mut().find(|entry| entry.key() == target_key) {
                *existing = moved.operation();
            } else {
                entries.push(moved.operation());
            }
            touched.insert(target_key);
        }
    } else {
        if owners(&groups, &target_key).next().is_some() {
            return Err(invalid(
                "目标仍由配置组管理。请移入对应配置组，或先停用相关组。",
            ));
        }
        touched.insert(target_key);
        baseline.put(resolve(&baseline.get(&moved.name, moved.scope), &moved)?);
    }

    groups.retain(|group| !group.entries().is_empty());
    let extra = [
        Variable::missing(&entry.name, entry.scope),
        Variable::missing(&moved.name, moved.scope),
    ];
    let mut plan = reconcile(
        current,
        state,
        groups,
        touched,
        label,
        false,
        Some((baseline, extra)),
    )?;
    if source.is_none() {
        plan.description(state, &entry.name, entry.scope, None);
    }
    if target.is_none() {
        let description = if moved.mode == Mode::Delete {
            None
        } else {
            moved.description.as_deref()
        };
        plan.description(state, &moved.name, moved.scope, description);
    }
    ProfileEntryChange::validate_all(&changes, state)?;
    plan.profile_changes = changes;
    Ok(plan)
}

fn active_entries<'a>(groups: &'a mut [Lease], profile_id: &str) -> Option<&'a mut Vec<Entry>> {
    groups
        .iter_mut()
        .find(|group| group.profile_id == profile_id)?
        .entries
        .as_mut()
}

pub fn move_batch(current: &Snapshot, state: &State, requests: &[MoveRequest]) -> Result<Plan> {
    if requests.is_empty() {
        return Err(invalid("请先选择要移动的变量。"));
    }
    let mut sources = BTreeSet::new();
    let mut targets = BTreeSet::new();
    for request in requests {
        if trimmed(&request.name).is_empty() {
            return Err(invalid("移动请求缺少变量名称。"));
        }
        validate_scope(request.source.scope)?;
        validate_scope(request.target.scope)?;
        if !sources.insert(request.source.key(&request.name)) {
            return Err(invalid(format!(
                "同一来源变量不能重复选择：{}",
                request.name
            )));
        }
        if !targets.insert(request.target.key(&request.name)) {
            return Err(invalid(format!(
                "多个选中变量会写入同一目标：{}（{}）。请保留各变量原范围，或只选择其中一个来源。",
                request.name,
                scope_label(request.target.scope)
            )));
        }
    }
    let moving: Vec<_> = requests
        .iter()
        .filter(|request| request.source.key(&request.name) != request.target.key(&request.name))
        .collect();
    if moving.is_empty() {
        return Err(invalid("选中的变量已在目标位置，无需移动。"));
    }
    for request in &moving {
        if sources.contains(&request.target.key(&request.name)) {
            return Err(invalid(format!(
                "移动目标也是本次选中的来源：{}。请分开移动，避免覆盖选中的原值。",
                request.name
            )));
        }
    }
    if requests.len() == 1 {
        return move_one(current, state, moving[0]);
    }

    // Preview each step on copies, and then derive one transaction against the original state.
    let mut shadow_state = state.clone();
    let mut shadow = current.clone();
    let mut before_values = BTreeMap::new();
    let mut definitions: BTreeMap<_, ProfileEntryChange> = BTreeMap::new();
    let mut descriptions = BTreeMap::new();
    let mut destinations = Vec::new();
    for request in &moving {
        let mut step = move_one(&shadow, &shadow_state, request)?;
        let target = request
            .target
            .profile(state)?
            .map_or("本机", |profile| &profile.name);
        let destination = format!("{target}（{}）", scope_label(request.target.scope));
        if !destinations.contains(&destination) {
            destinations.push(destination);
        }
        for value in step.preconditions {
            before_values
                .entry(value.key())
                .or_insert_with(|| current.get(&value.name, value.scope));
        }
        for change in &step.profile_changes {
            let key = (change.profile_id.clone(), change.key()?);
            definitions
                .entry(key)
                .and_modify(|combined| combined.after.clone_from(&change.after))
                .or_insert_with(|| change.clone());
        }
        for change in step.changes {
            shadow.put(change.after);
        }
        for change in &step.description_changes {
            descriptions.insert(change.key(), (change.name.clone(), change.scope));
        }
        DescriptionChange::apply_all(&step.description_changes, &mut shadow_state);
        ProfileEntryChange::apply_all(&step.profile_changes, &mut shadow_state)?;
        shadow_state.assign_groups(std::mem::take(&mut step.next_groups));
    }
    let mut label = format!(
        "批量移动 · {} 项 → {}",
        moving.len(),
        destinations.join("、")
    );
    if moving.len() < requests.len() {
        label.push_str(&format!(
            " · {} 项已在目标位置，保留",
            requests.len() - moving.len()
        ));
    }
    let mut plan = Plan {
        label,
        before_groups: state.groups().to_vec(),
        next_groups: shadow_state.groups().to_vec(),
        composition_note: Some("批量移动保持配置组优先级，并重新计算全部受影响变量。".into()),
        preconditions: before_values.values().cloned().collect(),
        ..Plan::default()
    };
    for (name, scope) in descriptions.into_values() {
        plan.description(state, &name, scope, shadow_state.description(scope, &name));
    }
    for before in before_values.into_values() {
        let after = shadow.get(&before.name, before.scope);
        if !before.same_value(&after) {
            plan.changes.push(Change { before, after });
        }
    }
    plan.profile_changes = definitions
        .into_values()
        .filter(|change| !same_entry(change.before.as_ref(), change.after.as_ref()))
        .collect();
    ProfileEntryChange::validate_all(&plan.profile_changes, state)?;
    Ok(plan)
}
