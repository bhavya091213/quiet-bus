//! Looks up processes: who started them, from which file, and its description.

#![allow(unsafe_code)]

use std::collections::HashMap;

use quietbus_core::platform::PlatformError;
use windows::core::{Owned, HSTRING, PCWSTR, PWSTR};
use windows::Win32::Foundation::{E_ACCESSDENIED, FILETIME, HANDLE, WAIT_OBJECT_0};
use windows::Win32::Storage::FileSystem::{
    GetFileVersionInfoSizeW, GetFileVersionInfoW, VerQueryValueW,
};
use windows::Win32::System::Diagnostics::ToolHelp::{
    CreateToolhelp32Snapshot, Process32FirstW, Process32NextW, PROCESSENTRY32W, TH32CS_SNAPPROCESS,
};
use windows::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, QueryFullProcessImageNameW, WaitForSingleObject,
    PROCESS_ACCESS_RIGHTS, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
    PROCESS_SYNCHRONIZE,
};

use crate::app_identity::ProcessFacts;
use crate::com::os_error;
use crate::routing::Root;

/// The longest path Windows allows, in UTF-16 units.
const MAX_PATH_UNITS: usize = 32_768;

/// Used when a file does not say which language its texts are in: US English,
/// Unicode.
const DEFAULT_LANGUAGE: [u16; 2] = [0x0409, 0x04b0];

/// Every process at one moment, by id: its parent's id and its file name.
pub(crate) struct ProcessTable(HashMap<u32, (u32, String)>);

impl ProcessTable {
    pub(crate) fn snapshot() -> Result<Self, PlatformError> {
        // SAFETY: the returned handle is valid and owned only by `Owned`.
        let snapshot = unsafe {
            CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0)
                .map(|handle| Owned::new(handle))
                .map_err(|error| os_error("listing processes", &error))?
        };
        let mut entry = PROCESSENTRY32W {
            dwSize: size_of::<PROCESSENTRY32W>() as u32,
            ..Default::default()
        };
        let mut table = HashMap::new();
        // SAFETY: `entry` is writable and carries its own size, as required.
        let mut next = unsafe { Process32FirstW(*snapshot, &mut entry) };
        // The call fails after the last process.
        while next.is_ok() {
            table.insert(
                entry.th32ProcessID,
                (entry.th32ParentProcessID, until_null(&entry.szExeFile)),
            );
            // SAFETY: as above.
            next = unsafe { Process32NextW(*snapshot, &mut entry) };
        }
        Ok(Self(table))
    }

    pub(crate) fn ids(&self) -> Vec<u32> {
        self.0.keys().copied().collect()
    }

    /// `None` when the process was not running at the time of the snapshot.
    pub(crate) fn facts(&self, pid: u32) -> Option<ProcessFacts> {
        let (parent, file) = self.0.get(&pid)?;
        // Some protected games refuse this. They are still listed, by file name.
        let owned = open(pid, PROCESS_QUERY_LIMITED_INFORMATION).ok();
        // A plain copy. `owned` closes the handle at the end of this function.
        let process = owned.as_deref().copied();
        Some(ProcessFacts {
            parent: *parent,
            started: process.and_then(start_time),
            path: process.and_then(image_path).unwrap_or_else(|| file.clone()),
        })
    }
}

/// Tells when one process ends, even if its id is used again.
pub(crate) struct ProcessWatch(Owned<HANDLE>);

impl ProcessWatch {
    /// `None` when the process refuses to be watched. Fails when it is gone or
    /// another one has its id. While the watch lives, the id is not used again.
    pub(crate) fn open(root: Root) -> Result<Option<Self>, PlatformError> {
        let rights = PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION;
        let (watch, started) = match open(root.pid, rights) {
            Ok(process) => {
                let started = start_time(*process);
                (Some(Self(process)), started)
            }
            // It may still allow one of the two.
            Err(error) if error.code() == E_ACCESSDENIED => {
                let query = open(root.pid, PROCESS_QUERY_LIMITED_INFORMATION).ok();
                let watch = open(root.pid, PROCESS_SYNCHRONIZE).ok().map(Self);
                (watch, query.and_then(|process| start_time(*process)))
            }
            Err(error) => return Err(os_error("finding the app's process again", &error)),
        };
        root.check(started, watch.as_ref().is_some_and(Self::has_ended))?;
        Ok(watch)
    }

    pub(crate) fn has_ended(&self) -> bool {
        // SAFETY: the handle is open for waiting for as long as `self` lives.
        unsafe { WaitForSingleObject(*self.0, 0) == WAIT_OBJECT_0 }
    }
}

fn open(pid: u32, rights: PROCESS_ACCESS_RIGHTS) -> windows::core::Result<Owned<HANDLE>> {
    // SAFETY: the returned handle is valid and owned only by `Owned`.
    unsafe { OpenProcess(rights, false, pid).map(|handle| Owned::new(handle)) }
}

fn start_time(process: HANDLE) -> Option<u64> {
    let [mut created, mut exited, mut kernel, mut user] = [FILETIME::default(); 4];
    // SAFETY: the handle is open for queries, and all four outputs are writable.
    unsafe { GetProcessTimes(process, &mut created, &mut exited, &mut kernel, &mut user) }.ok()?;
    Some(u64::from(created.dwHighDateTime) << 32 | u64::from(created.dwLowDateTime))
}

fn image_path(process: HANDLE) -> Option<String> {
    let mut buffer = vec![0u16; MAX_PATH_UNITS];
    let mut length = MAX_PATH_UNITS as u32;
    // SAFETY: the handle is open for queries, and `length` is the buffer's size.
    unsafe {
        QueryFullProcessImageNameW(
            process,
            PROCESS_NAME_WIN32,
            PWSTR(buffer.as_mut_ptr()),
            &mut length,
        )
    }
    .ok()?;
    let path = buffer.get(..length as usize)?;
    (!path.is_empty()).then(|| String::from_utf16_lossy(path))
}

/// The "File description" from a program's properties. It reads the file, so
/// callers should remember the answer.
pub(crate) fn file_description(path: &str) -> Option<String> {
    let path = HSTRING::from(path);
    // SAFETY: `path` is null-terminated and outlives the call.
    let size = unsafe { GetFileVersionInfoSizeW(&path, None) };
    if size == 0 {
        return None;
    }
    // Whole u32s, because the block holds aligned structures.
    let mut block = vec![0u32; (size as usize).div_ceil(4)];
    // SAFETY: the block has room for `size` bytes.
    unsafe { GetFileVersionInfoW(&path, None, size, block.as_mut_ptr().cast()) }.ok()?;

    let [language, code_page] = query(&block, "\\VarFileInfo\\Translation", 1)
        .and_then(|words| words.first_chunk::<2>().copied())
        .unwrap_or(DEFAULT_LANGUAGE);
    let key = format!("\\StringFileInfo\\{language:04x}{code_page:04x}\\FileDescription");
    query(&block, &key, 2).map(until_null)
}

/// Finds one value in a version block as UTF-16 units. `unit_bytes` is the size
/// Windows counts this value's length in: 1 for binary values, 2 for texts.
fn query<'a>(block: &'a [u32], key: &str, unit_bytes: usize) -> Option<&'a [u16]> {
    let key = HSTRING::from(key);
    let mut value = std::ptr::null_mut();
    let mut length = 0;
    // SAFETY: `block` was filled by `GetFileVersionInfoW`, and both outputs are
    // writable.
    let found = unsafe {
        VerQueryValueW(
            block.as_ptr().cast(),
            PCWSTR(key.as_ptr()),
            &mut value,
            &mut length,
        )
    };
    let value = value.cast_const().cast::<u16>();
    if !found.as_bool() || value.is_null() || !value.is_aligned() || length == 0 {
        return None;
    }
    let units = length as usize * unit_bytes / 2;
    // The file is untrusted, so make sure that the value lies inside the block.
    let bounds = block.as_ptr_range();
    let end = (value as usize).checked_add(units * 2)?;
    if (value as usize) < bounds.start as usize || end > bounds.end as usize {
        return None;
    }
    // SAFETY: the range was just checked, is aligned, and borrows `block`.
    Some(unsafe { std::slice::from_raw_parts(value, units) })
}

fn until_null(units: &[u16]) -> String {
    let text = units.split(|unit| *unit == 0).next().unwrap_or_default();
    String::from_utf16_lossy(text)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::process::{Child, Command, Stdio};

    /// It waits for input that never comes.
    fn waiting_child() -> (Child, Root) {
        let child = Command::new("cmd")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .spawn()
            .unwrap();
        let facts = ProcessTable::snapshot().unwrap().facts(child.id()).unwrap();
        let root = Root {
            pid: child.id(),
            started: facts.started,
        };
        (child, root)
    }

    #[test]
    fn a_process_that_is_gone_or_replaced_is_not_watched() {
        let (mut child, root) = waiting_child();
        let replaced = Root {
            started: root.started.map(|time| time - 1),
            ..root
        };
        let running = (ProcessWatch::open(root), ProcessWatch::open(replaced));
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(matches!(running.0, Ok(Some(_))));
        assert!(matches!(running.1, Err(PlatformError::Os(_))));
        drop(running);
        // `child` still holds the ended process, so its id can be opened.
        let ended = ProcessWatch::open(root);
        assert!(matches!(ended, Err(PlatformError::Os(_))));
        drop(child);
        let gone = ProcessWatch::open(root);
        assert!(matches!(gone, Err(PlatformError::Os(_))));
    }

    #[test]
    fn an_ended_process_is_noticed_and_no_longer_listed() {
        let (mut child, root) = waiting_child();
        let watch = ProcessWatch::open(root).unwrap().unwrap();
        let facts = || ProcessTable::snapshot().unwrap().facts(child.id());
        let running = (watch.has_ended(), facts());
        child.kill().unwrap();
        child.wait().unwrap();
        assert!(!running.0);
        assert_eq!(running.1.unwrap().parent, std::process::id());
        // `watch` still holds the process, and Windows must leave it out anyway.
        assert!(watch.has_ended());
        assert_eq!(ProcessTable::snapshot().unwrap().facts(child.id()), None);
    }
}
