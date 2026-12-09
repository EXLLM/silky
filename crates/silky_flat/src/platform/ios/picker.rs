//! 系统的文档选择框（UIDocumentPickerViewController）。
//!
//! 文件按导入模式选：系统把选中的文件复制进应用的临时目录（tmp/<应用标识>-Inbox），交出的就是副本的路径，
//! 与 Android 一样是副本，要留着的自己复制。文件夹没有导入模式：打开模式给的是原处的文件夹（只在安全域内能读），
//! 在后台线程里整个复制进 tmp/picked 再交出（同 Android 的 pick_folder），每次选文件夹换掉上一次的副本

use std::cell::RefCell;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow};
use dispatch2::{DispatchQueue, MainThreadBound};
use futures::channel::oneshot;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, ProtocolObject};
use objc2::{DefinedClass, MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_foundation::{NSArray, NSObjectProtocol, NSString, NSURL};
#[allow(deprecated)]
use objc2_ui_kit::UIDocumentPickerMode;
use objc2_ui_kit::{UIDocumentPickerDelegate, UIDocumentPickerViewController};

use super::platform::state;

type Reply = oneshot::Sender<Result<Option<Vec<PathBuf>>>>;
pub(crate) type PickResult = oneshot::Receiver<Result<Option<Vec<PathBuf>>>>;

/// 一次选择在等的回复，与选的是不是文件夹
struct Waiting {
    reply: Option<Reply>,
    folder: bool,
}

define_class!(
    // SAFETY: NSObject 对子类没有额外要求；选择框在主线程上调代理
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SilkyDocumentPickerDelegate"]
    #[ivars = RefCell<Waiting>]
    struct PickerDelegate;

    unsafe impl NSObjectProtocol for PickerDelegate {}

    unsafe impl UIDocumentPickerDelegate for PickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn did_pick(&self, _controller: &UIDocumentPickerViewController, urls: &NSArray<NSURL>) {
            self.finish(Some(urls));
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn cancelled(&self, _controller: &UIDocumentPickerViewController) {
            self.finish(None);
        }
    }
);

thread_local! {
    /// 选择框只弱引用代理：在这里留着，下一次选择时换掉（不在代理自己的方法里放掉它）
    static DELEGATE: RefCell<Option<Retained<PickerDelegate>>> = const { RefCell::new(None) };
}

impl PickerDelegate {
    fn new(mtm: MainThreadMarker, reply: Reply, folder: bool) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(RefCell::new(Waiting { reply: Some(reply), folder }));
        // SAFETY: NSObject 的 init
        unsafe { msg_send![super(this), init] }
    }

    fn finish(&self, urls: Option<&NSArray<NSURL>>) {
        let (reply, folder) = {
            let mut w = self.ivars().borrow_mut();
            (w.reply.take(), w.folder)
        };
        let Some(reply) = reply else { return };
        let urls: Vec<Retained<NSURL>> = urls.map(|u| u.iter().collect()).unwrap_or_default();
        if folder {
            match urls.into_iter().next() {
                Some(url) => copy_folder(url, reply, self.mtm()),
                None => drop(reply.send(Ok(None))),
            }
            return;
        }
        let paths: Vec<PathBuf> = urls.iter().filter_map(|u| u.path()).map(|p| PathBuf::from(p.to_string())).collect();
        reply.send(Ok(Some(paths).filter(|p| !p.is_empty()))).ok();
    }
}

/// 选文件：types 为统一类型标识（"public.image"），空为不限
pub(crate) fn pick_files(types: &[&str], multiple: bool) -> PickResult {
    let types: Vec<&str> = if types.is_empty() { vec!["public.item"] } else { types.to_vec() };
    #[allow(deprecated)]
    present(&types, UIDocumentPickerMode::Import, multiple, false)
}

/// 选一个文件夹，交出它整个复制过来的那一份
pub(crate) fn pick_folder() -> PickResult {
    #[allow(deprecated)]
    present(&["public.folder"], UIDocumentPickerMode::Open, false, true)
}

#[allow(deprecated)]
fn present(types: &[&str], mode: UIDocumentPickerMode, multiple: bool, folder: bool) -> PickResult {
    let (tx, rx) = oneshot::channel();
    let Some(controller) = state().and_then(|s| s.view_controller()) else {
        tx.send(Err(anyhow!("the iOS window is not ready"))).ok();
        return rx;
    };
    // 已经盖着一个选择框（连点了两下）：这一次不弹
    if controller.presentedViewController().is_some() {
        tx.send(Ok(None)).ok();
        return rx;
    }
    let mtm = controller.mtm();
    let types: Vec<Retained<NSString>> = types.iter().map(|t| NSString::from_str(t)).collect();
    let types = NSArray::from_retained_slice(&types);
    let picker = UIDocumentPickerViewController::initWithDocumentTypes_inMode(UIDocumentPickerViewController::alloc(mtm), &types, mode);
    picker.setAllowsMultipleSelection(multiple);
    let delegate = PickerDelegate::new(mtm, tx, folder);
    picker.setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    // 换掉上一次的代理：还在等的（不该有）当作取消
    if let Some(old) = DELEGATE.with(|d| d.borrow_mut().replace(delegate)) {
        if let Some(reply) = old.ivars().borrow_mut().reply.take() {
            reply.send(Ok(None)).ok();
        }
    }
    controller.presentViewController_animated_completion(&picker, true, None);
    rx
}

/// 原处的文件夹在安全域里：开着访问权在后台线程里复制，复制完回主线程放掉
fn copy_folder(url: Retained<NSURL>, reply: Reply, mtm: MainThreadMarker) {
    // SAFETY: 主线程上的 NSURL；成对调用 stop（见下）
    let scoped = unsafe { url.startAccessingSecurityScopedResource() };
    let Some(from) = url.path().map(|p| PathBuf::from(p.to_string())) else {
        reply.send(Err(anyhow!("the picked folder has no local path"))).ok();
        return;
    };
    let url = MainThreadBound::new(url, mtm);
    std::thread::spawn(move || {
        let copied = copy_into_picked(&from);
        DispatchQueue::main().exec_async(move || {
            let mtm = MainThreadMarker::new().expect("主队列在主线程上");
            if scoped {
                // SAFETY: 与上面的 start 成对
                unsafe { url.get(mtm).stopAccessingSecurityScopedResource() };
            }
            reply.send(copied.map(|p| Some(vec![p]))).ok();
        });
    });
}

/// 整个文件夹复制进 tmp/picked/<文件夹名>（先清掉上一次的），返回那一份的路径
fn copy_into_picked(from: &Path) -> Result<PathBuf> {
    let root = std::env::temp_dir().join("picked");
    if root.exists() {
        std::fs::remove_dir_all(&root).ok();
    }
    let name = from.file_name().map_or_else(|| "folder".into(), |n| n.to_os_string());
    let to = root.join(name);
    copy_tree(from, &to).with_context(|| format!("copying {}", from.display()))?;
    Ok(to)
}

/// 递归复制；符号链接不跟
fn copy_tree(from: &Path, to: &Path) -> Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let kind = entry.file_type()?;
        let target = to.join(entry.file_name());
        if kind.is_dir() {
            copy_tree(&entry.path(), &target)?;
        } else if kind.is_file() {
            std::fs::copy(entry.path(), &target)?;
        }
    }
    Ok(())
}
