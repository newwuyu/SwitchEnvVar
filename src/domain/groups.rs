use super::*;

pub(super) fn owners<'a>(groups: &'a [Lease], key: &Key) -> impl Iterator<Item = &'a Lease> {
    groups
        .iter()
        .filter(move |group| group.entries().iter().any(|entry| entry.key() == *key))
}

pub(super) fn foundation(current: &Snapshot, groups: &[Lease]) -> Snapshot {
    let mut result = current.clone();
    let mut seen = BTreeSet::new();
    for value in groups.iter().flat_map(|group| &group.original) {
        if seen.insert(value.key()) {
            result.put(value.clone());
        }
    }
    result
}

fn effective(groups: &[Lease]) -> BTreeMap<Key, &Variable> {
    groups
        .iter()
        .flat_map(|group| &group.applied)
        .map(|value| (value.key(), value))
        .collect()
}

pub(crate) fn same_groups(left: &[Lease], right: &[Lease]) -> bool {
    fn same_values(left: &[Variable], right: &[Variable]) -> bool {
        left.len() == right.len()
            && left
                .iter()
                .zip(right)
                .all(|(a, b)| a.key() == b.key() && a.same_value(b))
    }
    left.len() == right.len()
        && left.iter().zip(right).all(|(a, b)| {
            a.profile_id == b.profile_id
                && a.entries().len() == b.entries().len()
                && a.entries()
                    .iter()
                    .zip(b.entries())
                    .all(|(a, b)| a.same_operation(b))
                && same_values(&a.original, &b.original)
                && same_values(&a.applied, &b.applied)
        })
}

pub(crate) fn merge_path(existing: &str, addition: &str, prepend: bool) -> String {
    let (first, second) = if prepend {
        (addition, existing)
    } else {
        (existing, addition)
    };
    let mut seen = BTreeSet::new();
    first
        .split(';')
        .chain(second.split(';'))
        .map(trimmed)
        .filter(|path| {
            let units: Vec<_> = path.encode_utf16().take(4).collect();
            let is_drive_root = matches!(units.as_slice(), [_, 58, 47 | 92]);
            let compare = if is_drive_root {
                path
            } else {
                path.trim_end_matches(['\\', '/'])
            };
            !path.is_empty() && seen.insert(invariant_uppercase(compare))
        })
        .collect::<Vec<_>>()
        .join(";")
}

pub(super) fn resolve(baseline: &Variable, entry: &Entry) -> Result<Variable> {
    entry.validate()?;
    baseline.require_string()?;
    let mut result = direct_value(baseline, entry);
    if matches!(entry.mode, Mode::Prepend | Mode::Append) {
        result.value = merge_path(
            if baseline.exists { &baseline.value } else { "" },
            &entry.value,
            entry.mode == Mode::Prepend,
        );
        if baseline.kind == EXPAND_STRING {
            result.kind = EXPAND_STRING;
        }
    }
    if result.value.encode_utf16().count() > 32766 {
        return Err(invalid(format!("{} 合并后的值过长。", entry.name)));
    }
    Ok(result)
}

fn direct_value(baseline: &Variable, entry: &Entry) -> Variable {
    Variable {
        name: if baseline.exists {
            baseline.name.clone()
        } else {
            entry.name.clone()
        },
        value: entry.value.clone(),
        scope: entry.scope,
        kind: entry.kind,
        exists: entry.mode != Mode::Delete,
    }
}

fn definition(profile: &Profile) -> Result<Lease> {
    if profile.entries.is_empty() {
        return Err(invalid("配置组还没有变量。先添加变量，再启用。"));
    }
    profile.validate_entries()?;
    Ok(Lease {
        profile_id: profile.id.clone(),
        profile_name: profile.name.clone(),
        entries: Some(profile.entries.iter().map(Entry::operation).collect()),
        original: Vec::new(),
        applied: Vec::new(),
    })
}

pub(super) fn reconcile(
    current: &Snapshot,
    state: &State,
    mut definitions: Vec<Lease>,
    touched: BTreeSet<Key>,
    label: String,
    keep_external: bool,
    moved: Option<(Snapshot, [Variable; 2])>,
) -> Result<Plan> {
    let before = state.groups();
    let (mut working, extra) = match moved {
        Some((snapshot, keys)) => (snapshot, Some(keys)),
        None => (foundation(current, before), None),
    };
    let old = effective(before);
    let mut templates: BTreeMap<_, _> = old
        .iter()
        .map(|(key, value)| (key.clone(), (*value).clone()))
        .collect();
    for entry in definitions.iter().flat_map(Lease::entries) {
        templates.insert(entry.key(), Variable::missing(&entry.name, entry.scope));
    }
    for value in extra.into_iter().flatten() {
        templates.insert(value.key(), value);
    }

    let mut conflicts = Vec::new();
    for key in &touched {
        let Some(expected) = old.get(key) else {
            continue;
        };
        let actual = current.get(&expected.name, expected.scope);
        if !actual.same_value(expected) {
            if keep_external && owners(&definitions, key).next().is_none() {
                working.put(actual);
            } else {
                conflicts.push(format!(
                    "{}（{}）",
                    expected.name,
                    scope_label(expected.scope)
                ));
            }
        }
    }
    if !conflicts.is_empty() {
        return Err(conflict(format!(
            "这些变量被其他软件修改：{}。停用时仅能保留不再由其他配置组管理的外部值。",
            conflicts.join("、")
        )));
    }

    for group in &mut definitions {
        let mut original = Vec::new();
        let mut applied = Vec::new();
        for entry in group.entries() {
            let baseline = working.get(&entry.name, entry.scope);
            let result = resolve(&baseline, entry)?;
            original.push(baseline);
            working.put(result.clone());
            applied.push(result);
        }
        group.original = original;
        group.applied = applied;
    }

    let mut plan = Plan {
        label,
        before_groups: before.to_vec(),
        ..Plan::default()
    };
    let mut note = "默认按启用顺序叠加，优先级数字越大越高。设置/删除由高优先组覆盖；前置/追加依次合并。更新保持优先级，停用时重新计算其余组。".to_owned();
    let mut shared = Vec::new();
    for key in &touched {
        let template = templates
            .get(key)
            .ok_or_else(|| invalid("缺少变量的范围与名称。"))?;
        let before = current.get(&template.name, template.scope);
        let after = working.get(&template.name, template.scope);
        before.require_string()?;
        plan.preconditions.push(before.clone());
        if !before.same_value(&after) {
            plan.changes.push(Change { before, after });
        }
        let names: Vec<_> = owners(&definitions, key)
            .map(|owner| owner.profile_name.as_str())
            .collect();
        if names.len() > 1 {
            shared.push(format!(
                "{}（{}）：{}",
                template.name,
                scope_label(template.scope),
                names.join(" → ")
            ));
        }
    }
    if !shared.is_empty() {
        note.push_str(&format!("\n\n重叠变量：\n{}", shared.join("\n")));
    }
    plan.composition_note = Some(note);
    plan.next_groups = definitions;
    Ok(plan)
}

pub fn set_enabled(
    current: &Snapshot,
    state: &State,
    profile_id: &str,
    enabled: bool,
    keep_external: bool,
) -> Result<Plan> {
    let profile = state.profile(profile_id)?;
    let mut definitions = state.groups().to_vec();
    let index = definitions
        .iter()
        .position(|group| group.profile_id == profile.id);
    let mut touched = BTreeSet::new();
    if let Some(index) = index {
        touched.extend(definitions[index].entries().iter().map(Entry::key));
    }
    if enabled && !profile.entries.is_empty() {
        let updated = definition(profile)?;
        touched.extend(updated.entries().iter().map(Entry::key));
        if let Some(index) = index {
            definitions[index] = updated;
        } else {
            definitions.push(updated);
        }
    } else if let Some(index) = index {
        definitions.remove(index);
    } else if enabled {
        return Err(invalid("配置组还没有变量。先添加变量，再启用。"));
    } else {
        return Err(invalid("此配置组尚未启用。"));
    }
    let verb = if !enabled {
        "停用"
    } else if index.is_some() {
        "更新"
    } else {
        "启用"
    };
    reconcile(
        current,
        state,
        definitions,
        touched,
        format!("{verb} · {}", profile.name),
        keep_external && !enabled,
        None,
    )
}

pub fn disable_all(current: &Snapshot, state: &State, keep_external: bool) -> Result<Plan> {
    let touched = state
        .groups()
        .iter()
        .flat_map(Lease::entries)
        .map(Entry::key)
        .collect();
    reconcile(
        current,
        state,
        Vec::new(),
        touched,
        "停用全部配置组".into(),
        keep_external,
        None,
    )
}

pub fn prioritize(current: &Snapshot, state: &State, profile_id: &str) -> Result<Plan> {
    let mut definitions = state.groups().to_vec();
    let index = definitions
        .iter()
        .position(|group| group.profile_id == profile_id)
        .ok_or_else(|| invalid("请先启用此配置组。"))?;
    let group = definitions.remove(index);
    let touched = group.entries().iter().map(Entry::key).collect();
    let label = format!("提高优先级 · {}", group.profile_name);
    definitions.push(group);
    reconcile(current, state, definitions, touched, label, false, None)
}

pub fn edit(current: &Snapshot, state: &State, entry: &Entry) -> Result<Plan> {
    entry.validate()?;
    if owners(state.groups(), &entry.key()).next().is_some() {
        return Err(invalid(
            "此变量由配置组管理。请在配置组中编辑，或先停用相关组。",
        ));
    }
    let before = current.get(&entry.name, entry.scope);
    before.require_string()?;
    let after = direct_value(&before, entry);
    let verb = if after.exists { "编辑" } else { "删除" };
    let mut plan = Plan {
        label: format!("{verb} · {}", entry.name),
        preconditions: vec![before.clone()],
        before_groups: state.groups().to_vec(),
        next_groups: state.groups().to_vec(),
        ..Plan::default()
    };
    if !before.same_value(&after) {
        plan.changes.push(Change { before, after });
    }
    let description = if entry.mode == Mode::Delete {
        None
    } else {
        entry.description.as_deref()
    };
    plan.description(state, &entry.name, entry.scope, description);
    Ok(plan)
}

pub fn undo(current: &Snapshot, state: &State, history: &History) -> Result<Plan> {
    let mut history = history.clone();
    history.normalize()?;
    let before = history.before_groups.unwrap_or_default();
    let after = history.after_groups.unwrap_or_default();
    for group in &before {
        if state.profile(&group.profile_id).is_err() {
            return Err(conflict("要恢复的配置组已被删除，不能恢复其启用状态。"));
        }
    }
    let mut preconditions = Vec::new();
    let mut check = |expected: &Variable| -> Result<()> {
        let actual = current.get(&expected.name, expected.scope);
        if !actual.same_value(expected) {
            return Err(conflict(format!(
                "{} 已再次修改，不能覆盖它来恢复旧值或管理归属。",
                expected.name
            )));
        }
        preconditions.push(actual);
        Ok(())
    };
    for change in &history.changes {
        check(&change.after)?;
    }
    let effective_after = effective(&after);
    if let Some(conditions) = &history.after_conditions {
        for condition in conditions {
            check(condition)?;
        }
    } else if history.profile_changes.is_some() {
        for (key, value) in effective(&before) {
            if !effective_after.contains_key(&key)
                && !history
                    .changes
                    .iter()
                    .any(|change| change.after.key() == key)
            {
                check(value)?;
            }
        }
    }
    for value in effective_after.into_values() {
        check(value)?;
    }

    let mut plan = Plan {
        label: format!("恢复上次状态 · {}", history.label),
        preconditions,
        before_groups: after,
        next_groups: before,
        ..Plan::default()
    };
    plan.changes = history
        .changes
        .into_iter()
        .map(|change| Change {
            before: change.after,
            after: change.before,
        })
        .collect();
    plan.profile_changes = history
        .profile_changes
        .unwrap_or_default()
        .into_iter()
        .map(|mut change| {
            std::mem::swap(&mut change.before, &mut change.after);
            change
        })
        .collect();
    plan.description_changes = history
        .description_changes
        .unwrap_or_default()
        .into_iter()
        .map(|mut change| {
            std::mem::swap(&mut change.before, &mut change.after);
            change
        })
        .collect();
    ProfileEntryChange::validate_all(&plan.profile_changes, state)?;
    DescriptionChange::validate_all(&plan.description_changes, state)?;
    Ok(plan)
}
