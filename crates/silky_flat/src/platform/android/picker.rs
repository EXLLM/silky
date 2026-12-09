//! File picking through the system document picker (`ACTION_OPEN_DOCUMENT`).
//!
//! Documents come back as content URIs, which native code cannot open as
//! paths; the Java shell copies them into `getCacheDir()/picked` and reports
//! the copies' paths, each file in a directory of its own so that it keeps its
//! name. A folder (`ACTION_OPEN_DOCUMENT_TREE`) is copied whole. Each pick
//! replaces the previous pick's copies, so the paths stay valid until the next
//! pick: copy what you want to keep.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use futures::channel::oneshot;

use super::java::JavaBridge;
use super::platform::java;

type Reply = oneshot::Sender<Result<Option<Vec<PathBuf>>>>;
type ExportReply = oneshot::Sender<Result<Option<String>>>;

thread_local! {
    /// Requests waiting for the picker, by request id. Requests and results
    /// both arrive on the UI thread.
    static PENDING: RefCell<(i32, HashMap<i32, Reply>)> = RefCell::new((0, HashMap::new()));
    /// Exports waiting for MediaStore, by request id (see [`export`]).
    static EXPORTS: RefCell<(i32, HashMap<i32, ExportReply>)> = RefCell::new((0, HashMap::new()));
}

/// Copies a file from the app's private storage into the public Downloads
/// collection (`Download/<subdir>/<name>`), where file managers see it.
/// Resolves to the location to show the user, or an error.
pub(crate) fn export(path: &std::path::Path, name: &str, subdir: &str) -> oneshot::Receiver<Result<Option<String>>> {
    let (tx, rx) = oneshot::channel();
    let (Some(java), Some(path)) = (java(), path.to_str()) else {
        tx.send(Err(anyhow!("the Android activity is not running"))).ok();
        return rx;
    };
    let id = EXPORTS.with(|p| {
        let mut p = p.borrow_mut();
        p.0 = p.0.wrapping_add(1).max(1);
        let id = p.0;
        p.1.insert(id, tx);
        id
    });
    java.export_file(id, path, name, subdir);
    rx
}

/// Called by `SilkyNative.onFileExported`.
pub(crate) fn finish_export(request_id: i32, location: Option<String>, error: Option<String>) {
    let Some(tx) = EXPORTS.with(|p| p.borrow_mut().1.remove(&request_id)) else { return };
    let result = match (location, error) {
        (_, Some(error)) => Err(anyhow!("{error}")),
        (location, None) => Ok(location),
    };
    tx.send(result).ok();
}

/// Opens the picker for documents of the given MIME types (`"image/*"`; empty
/// for any). Resolves to the picked files' paths, `None` when the user
/// cancelled, or an error when no picker could be shown or a copy failed.
pub(crate) fn pick(mime_types: &[&str], multiple: bool) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    start(|java, id| java.pick_files(id, mime_types, multiple))
}

/// Opens the folder picker. Resolves to one path, a copy of the whole folder,
/// which stays until the next pick like any other pick's copies.
pub(crate) fn pick_folder() -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    start(|java, id| java.pick_folder(id))
}

/// Opens the folder picker for the folder's own path (no copy): for callers
/// holding "All files access". Folders outside the device's storage fail.
pub(crate) fn pick_folder_path() -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    start(|java, id| java.pick_folder_path(id))
}

fn start(open: impl FnOnce(&JavaBridge, i32)) -> oneshot::Receiver<Result<Option<Vec<PathBuf>>>> {
    let (tx, rx) = oneshot::channel();
    let Some(java) = java() else {
        tx.send(Err(anyhow!("the Android activity is not running"))).ok();
        return rx;
    };
    let id = PENDING.with(|p| {
        let mut p = p.borrow_mut();
        p.0 = p.0.wrapping_add(1).max(1);
        let id = p.0;
        p.1.insert(id, tx);
        id
    });
    open(&java, id);
    rx
}

/// Called by `SilkyNative.onFilesPicked`.
pub(crate) fn finish(request_id: i32, paths: Option<Vec<String>>, error: Option<String>) {
    let Some(tx) = PENDING.with(|p| p.borrow_mut().1.remove(&request_id)) else { return };
    let result = match (paths, error) {
        (_, Some(error)) => Err(anyhow!("{error}")),
        (Some(paths), None) if !paths.is_empty() => Ok(Some(paths.into_iter().map(PathBuf::from).collect())),
        _ => Ok(None),
    };
    tx.send(result).ok();
}
