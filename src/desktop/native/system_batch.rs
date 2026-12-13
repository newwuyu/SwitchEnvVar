//! A single approved batch. The ordinary engine owns the journal and all HKCU
//! writes. The temporary process may only apply or reverse listed HKLM changes.
use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::windows::fs::OpenOptionsExt;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant};

use sha2::{Digest, Sha256};
use uuid::Uuid;
use windows_sys::Win32::Foundation::{INVALID_HANDLE_VALUE, WAIT_OBJECT_0};
use windows_sys::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, PIPE_ACCESS_DUPLEX, SECURITY_IDENTIFICATION,
};
use windows_sys::Win32::System::Pipes::{
    CreateNamedPipeW, GetNamedPipeClientProcessId, GetNamedPipeServerProcessId,
    PIPE_REJECT_REMOTE_CLIENTS, PeekNamedPipe,
};
use windows_sys::Win32::System::Threading::{
    GetProcessId, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, QueryFullProcessImageNameW,
    WaitForSingleObject,
};

use super::bootstrap::{current_sid, elevated, launch_action};
use super::registry::RegistryEnvironment;
use crate::desktop::shell::wide;
use crate::domain::{Change, Result, SYSTEM, Scope, Snapshot, USER, Variable, conflict, invalid};
use crate::engine::{Environment, validate_change};

const MAX_BATCH: usize = 16 * 1024 * 1024;
const FLUSH: u32 = u32::MAX;
const STOP: u32 = u32::MAX - 1;
const INVALID: &str = "系统变量请求验证失败，请重新预览。";

fn name(id: Uuid) -> String {
    format!(r"\\.\pipe\SwitchEnvVar-commit-{id}")
}

fn server(id: Uuid) -> io::Result<File> {
    let raw = unsafe {
        CreateNamedPipeW(
            wide(&name(id)).as_ptr(),
            PIPE_ACCESS_DUPLEX | FILE_FLAG_FIRST_PIPE_INSTANCE,
            PIPE_REJECT_REMOTE_CLIENTS,
            1,
            65536,
            65536,
            0,
            null(),
        )
    };
    if raw == INVALID_HANDLE_VALUE {
        return Err(io::Error::last_os_error());
    }
    Ok(unsafe { File::from_raw_handle(raw) })
}

fn same_image(pid: u32) -> Result<OwnedHandle> {
    let raw = unsafe { OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid) };
    if raw.is_null() {
        return Err(io::Error::last_os_error().into());
    }
    let process = unsafe { OwnedHandle::from_raw_handle(raw) };
    let mut path = vec![0u16; 32768];
    let mut len = path.len() as u32;
    if unsafe { QueryFullProcessImageNameW(raw, 0, path.as_mut_ptr(), &mut len) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    let image = String::from_utf16(&path[..len as usize]).map_err(|_| invalid(INVALID))?;
    if !image.eq_ignore_ascii_case(&std::env::current_exe()?.to_string_lossy()) {
        return Err(invalid(INVALID));
    }
    Ok(process)
}

fn wait_peer(pipe: &File, child: &OwnedHandle) -> Result<()> {
    let pid = unsafe { GetProcessId(child.as_raw_handle()) };
    let start = Instant::now();
    // CreateFile connects even before ConnectNamedPipe. Wait without blocking
    // the parent forever if the helper exits before opening this unique pipe.
    loop {
        let mut client = 0;
        if unsafe { GetNamedPipeClientProcessId(pipe.as_raw_handle(), &mut client) } != 0
            && client != 0
        {
            if client != pid {
                return Err(invalid(INVALID));
            }
            return Ok(());
        }
        if start.elapsed() >= Duration::from_secs(12)
            || unsafe { WaitForSingleObject(child.as_raw_handle(), 20) } == WAIT_OBJECT_0
        {
            return Err(invalid("未连接到管理员进程，请使用当前 Windows 账号确认。"));
        }
    }
}

fn receive(pipe: &mut File, mut bytes: &mut [u8]) -> io::Result<()> {
    let start = Instant::now();
    while !bytes.is_empty() {
        let mut available = 0;
        if unsafe {
            PeekNamedPipe(
                pipe.as_raw_handle(),
                null_mut(),
                0,
                null_mut(),
                &mut available,
                null_mut(),
            )
        } == 0
        {
            return Err(io::Error::last_os_error());
        }
        if available > 0 {
            let size = bytes.len().min(available as usize);
            pipe.read_exact(&mut bytes[..size])?;
            bytes = &mut bytes[size..];
        } else if start.elapsed() > Duration::from_secs(60) {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "系统变量操作超时。",
            ));
        } else {
            std::thread::sleep(Duration::from_millis(2));
        }
    }
    Ok(())
}

fn receive_number(pipe: &mut File) -> io::Result<u32> {
    let mut bytes = [0; 4];
    receive(pipe, &mut bytes)?;
    Ok(u32::from_le_bytes(bytes))
}

fn respond(pipe: &mut File, result: Result<()>) -> Result<()> {
    let message = result.err().map(|e| e.to_string()).unwrap_or_default();
    pipe.write_all(&(message.len() as u32).to_le_bytes())?;
    pipe.write_all(message.as_bytes())?;
    Ok(())
}

fn response(pipe: &mut File) -> Result<()> {
    let n = receive_number(pipe)? as usize;
    if n == 0 {
        return Ok(());
    }
    if n > 64 * 1024 {
        return Err(invalid(INVALID));
    }
    let mut message = vec![0; n];
    receive(pipe, &mut message)?;
    Err(invalid(String::from_utf8_lossy(&message).into_owned()))
}

fn validate(changes: &[Change]) -> Result<()> {
    let mut keys = BTreeSet::new();
    if changes.is_empty() {
        return Err(invalid(INVALID));
    }
    for change in changes {
        validate_change(change)?;
        if change.before.scope != SYSTEM
            || change.after.scope != SYSTEM
            || !keys.insert(change.after.key())
            || change.before.same_value(&change.after)
        {
            return Err(invalid(INVALID));
        }
    }
    Ok(())
}

struct Batch {
    pipe: File,
    changes: Vec<Change>,
    _child: OwnedHandle,
}

pub(super) fn delegate(changes: &[Change]) -> Result<Option<Box<dyn Environment>>> {
    if elevated() || !changes.iter().any(|c| c.after.scope == SYSTEM) {
        return Ok(None);
    }
    let changes: Vec<_> = changes
        .iter()
        .filter(|c| c.after.scope == SYSTEM)
        .cloned()
        .collect();
    validate(&changes)?;
    let bytes = serde_json::to_vec(&changes)?;
    if bytes.len() > MAX_BATCH {
        return Err(invalid("一次修改的系统变量过多，请分批应用。"));
    }
    let id = Uuid::new_v4();
    let mut pipe = server(id)?;
    let child = launch_action(
        &std::env::current_exe()?,
        &[
            "--apply-system-batch".into(),
            current_sid()?,
            std::process::id().to_string(),
            id.to_string(),
            hex::encode(Sha256::digest(&bytes)),
        ],
    )?;
    wait_peer(&pipe, &child)?;
    pipe.write_all(&(bytes.len() as u32).to_le_bytes())?;
    pipe.write_all(&bytes)?;
    response(&mut pipe)?;
    Ok(Some(Box::new(Batch {
        pipe,
        changes,
        _child: child,
    })))
}

impl Drop for Batch {
    fn drop(&mut self) {
        let _ = self.pipe.write_all(&STOP.to_le_bytes());
    }
}

impl Environment for Batch {
    fn read(&mut self) -> Result<Snapshot> {
        RegistryEnvironment.read()
    }
    fn read_value(&mut self, name: &str, scope: Scope) -> Result<Variable> {
        RegistryEnvironment.read_value(name, scope)
    }
    fn ensure_writable(&mut self, scopes: &[Scope]) -> Result<()> {
        if scopes.contains(&USER) {
            RegistryEnvironment.ensure_writable(&[USER])?;
        }
        Ok(())
    }
    fn write(&mut self, value: &Variable) -> Result<()> {
        if value.scope != SYSTEM {
            return RegistryEnvironment.write(value);
        }
        let code = self
            .changes
            .iter()
            .enumerate()
            .find_map(|(i, c)| {
                if value == &c.after {
                    Some(i as u32 * 2)
                } else if value == &c.before {
                    Some(i as u32 * 2 + 1)
                } else {
                    None
                }
            })
            .ok_or_else(|| invalid(INVALID))?;
        self.pipe.write_all(&code.to_le_bytes())?;
        response(&mut self.pipe)
    }
    fn flush(&mut self, scopes: &[Scope]) -> Result<()> {
        if scopes.contains(&USER) {
            RegistryEnvironment.flush(&[USER])?;
        }
        if scopes.contains(&SYSTEM) {
            self.pipe.write_all(&FLUSH.to_le_bytes())?;
            response(&mut self.pipe)?;
        }
        Ok(())
    }
    fn notify(&mut self) {
        RegistryEnvironment.notify()
    }
}

fn apply(
    env: &mut impl Environment,
    change: &Change,
    reverse: bool,
    used: &mut bool,
) -> Result<()> {
    if reverse != *used {
        return Err(invalid(INVALID));
    }
    let (expected, value) = if reverse {
        (&change.after, &change.before)
    } else {
        (&change.before, &change.after)
    };
    if !env.read_value(&expected.name, SYSTEM)?.same_value(expected) {
        return Err(conflict("系统环境变量已被其他程序修改，请重新预览。"));
    }
    env.write(value)?;
    *used = !reverse;
    Ok(())
}

pub(super) fn serve(parent: u32, id: Uuid, digest: &str) -> Result<()> {
    if !elevated() || parent == 0 {
        return Err(invalid(INVALID));
    }
    let _requester = same_image(parent)?;
    // The ordinary pipe owner must never be able to impersonate this client.
    let pipe = OpenOptions::new()
        .read(true)
        .write(true)
        .security_qos_flags(SECURITY_IDENTIFICATION)
        .open(name(id))?;
    let mut owner = 0;
    if unsafe { GetNamedPipeServerProcessId(pipe.as_raw_handle(), &mut owner) } == 0
        || owner != parent
    {
        return Err(invalid(INVALID));
    }
    approved_channel(pipe, digest, &mut RegistryEnvironment)
}

fn approved_channel(mut pipe: File, digest: &str, env: &mut impl Environment) -> Result<()> {
    let size = receive_number(&mut pipe)? as usize;
    if size == 0 || size > MAX_BATCH {
        return Err(invalid(INVALID));
    }
    let mut bytes = vec![0u8; size];
    receive(&mut pipe, &mut bytes)?;
    if hex::encode(Sha256::digest(&bytes)) != digest {
        return Err(invalid(INVALID));
    }
    let changes: Vec<Change> = serde_json::from_slice(&bytes)?;
    validate(&changes)?;
    for change in &changes {
        if !env
            .read_value(&change.before.name, SYSTEM)?
            .same_value(&change.before)
        {
            return respond(&mut pipe, Err(conflict("系统变量已变化，请重新预览。")));
        }
    }
    let access = env.ensure_writable(&[SYSTEM]);
    let ready = access.is_ok();
    respond(&mut pipe, access)?;
    if !ready {
        return Ok(());
    }
    let mut used = vec![false; changes.len()];
    let mut reversed = false;
    loop {
        let code = receive_number(&mut pipe)?;
        if code == STOP {
            return Ok(());
        }
        let result = if code == FLUSH {
            env.flush(&[SYSTEM])
        } else {
            let index = (code / 2) as usize;
            let change = changes.get(index).ok_or_else(|| invalid(INVALID))?;
            let undo = code % 2 == 1;
            if reversed && !undo {
                return Err(invalid(INVALID));
            }
            reversed |= undo;
            apply(env, change, undo, &mut used[index])
        };
        respond(&mut pipe, result)?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::domain::STRING;
    fn sample(scope: Scope) -> Change {
        let value = Variable {
            name: "SWITCHENV_TEST".into(),
            value: "新值".into(),
            scope,
            kind: STRING,
            exists: true,
        };
        Change {
            before: Variable::missing(&value.name, scope),
            after: value,
        }
    }

    #[test]
    fn user_work_never_opens_the_elevation_channel() {
        assert!(delegate(&[]).unwrap().is_none());
        assert!(delegate(&[sample(USER)]).unwrap().is_none());
        let mut crossed = sample(SYSTEM);
        crossed.before.scope = USER;
        assert!(validate(&[crossed]).is_err());
        assert!(validate(&[sample(USER)]).is_err());
        assert!(validate(&[sample(SYSTEM), sample(SYSTEM)]).is_err());
    }

    #[test]
    fn helper_checks_values_before_apply_and_rollback() {
        let mut snapshot = Snapshot::default();
        let change = sample(SYSTEM);
        validate(std::slice::from_ref(&change)).unwrap();
        let mut used = false;
        assert!(apply(&mut snapshot, &change, true, &mut used).is_err());
        apply(&mut snapshot, &change, false, &mut used).unwrap();
        assert!(apply(&mut snapshot, &change, false, &mut used).is_err());
        let mut external = change.after.clone();
        external.value = "external".into();
        snapshot.put(external.clone());
        assert!(apply(&mut snapshot, &change, true, &mut used).is_err());
        assert_eq!(snapshot.get(&external.name, SYSTEM), external);
        snapshot.put(change.after.clone());
        apply(&mut snapshot, &change, true, &mut used).unwrap();
        assert!(!snapshot.get(&external.name, SYSTEM).exists);
    }

    #[test]
    fn approved_batch_applies_and_unwinds_over_one_pipe_and_detects_tampering() {
        let id = Uuid::new_v4();
        let host = server(id).unwrap();
        let peer = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name(id))
            .unwrap();
        let change = sample(SYSTEM);
        let bytes = serde_json::to_vec(std::slice::from_ref(&change)).unwrap();
        let digest = hex::encode(Sha256::digest(&bytes));
        let worker = std::thread::spawn(move || {
            let mut registry = Snapshot::default();
            approved_channel(peer, &digest, &mut registry).unwrap();
            registry
        });
        let mut client = Batch {
            pipe: host,
            changes: vec![change.clone()],
            _child: same_image(std::process::id()).unwrap(),
        };
        client
            .pipe
            .write_all(&(bytes.len() as u32).to_le_bytes())
            .unwrap();
        client.pipe.write_all(&bytes).unwrap();
        response(&mut client.pipe).unwrap();
        let mut outside = change.after.clone();
        outside.value.push('!');
        assert!(client.write(&outside).is_err());
        client.write(&change.after).unwrap();
        client.flush(&[SYSTEM]).unwrap();
        client.write(&change.before).unwrap();
        client.flush(&[SYSTEM]).unwrap();
        drop(client);
        assert!(
            !worker
                .join()
                .unwrap()
                .get(&change.after.name, SYSTEM)
                .exists
        );

        let id = Uuid::new_v4();
        let mut host = server(id).unwrap();
        let peer = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name(id))
            .unwrap();
        host.write_all(&(bytes.len() as u32).to_le_bytes()).unwrap();
        host.write_all(&bytes).unwrap();
        let mut registry = Snapshot::default();
        assert!(approved_channel(peer, "invalid", &mut registry).is_err());
        assert_eq!(registry.values().count(), 0);
    }

    #[test]
    fn local_pipe_identifies_peer_and_roundtrips_errors_without_registry_writes() {
        let id = Uuid::new_v4();
        let mut host = server(id).unwrap();
        let this = same_image(std::process::id()).unwrap();
        let mut peer = OpenOptions::new()
            .read(true)
            .write(true)
            .security_qos_flags(SECURITY_IDENTIFICATION)
            .open(name(id))
            .unwrap();
        wait_peer(&host, &this).unwrap();
        let mut owner = 0;
        assert_ne!(
            unsafe { GetNamedPipeServerProcessId(peer.as_raw_handle(), &mut owner) },
            0
        );
        assert_eq!(owner, std::process::id());
        host.write_all(&FLUSH.to_le_bytes()).unwrap();
        assert_eq!(receive_number(&mut peer).unwrap(), FLUSH);
        respond(&mut peer, Err(invalid("已取消"))).unwrap();
        assert!(
            response(&mut host)
                .unwrap_err()
                .to_string()
                .contains("已取消")
        );
        respond(&mut peer, Ok(())).unwrap();
        response(&mut host).unwrap();
    }
}
