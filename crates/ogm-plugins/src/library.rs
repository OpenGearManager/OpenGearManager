// SPDX-License-Identifier: MIT
//! Plugin libraries (docs/PLUGINS.md of ogm-sdk §3): load one, read its manifest, start it and talk to
//! it through the C ABI. The only module of the host with `unsafe` code.
//!
//! Loading a library runs its code (initializers, the entry function): only plugin files
//! the user installed are loaded, as with any program (§6). Libraries are never unloaded.
#![allow(unsafe_code)]

use std::ffi::c_void;
use std::panic::catch_unwind;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Condvar, Mutex, OnceLock};

use ogm_plugin_api::{PluginError, PluginInit, PluginManifest};
use ogm_plugin_sdk::abi::{ENTRY_V1, EntryV1, OgmHostV1, OgmPluginV1};
use ogm_protocol::plugin::RemotePlugin;
use ogm_protocol::rpc::Incoming;

/// The entry point of libraries built with the SDK of OpenPeripheralsManager, OGM's name
/// until 2026-12-26: another name for the same table and messages. Such libraries work as
/// they are, also with their file name (`libopm_plugin_*`, see `PluginFolder::libraries`).
/// Compatibility: to be removed with the next version of the ABI.
const FORMER_ENTRY_V1: &str = "opm_plugin_v1";

type CreateFn = unsafe extern "C" fn(*const OgmHostV1) -> *mut c_void;
type SendFn = unsafe extern "C" fn(*mut c_void, *const u8, usize);
type DestroyFn = unsafe extern "C" fn(*mut c_void);

/// A loaded plugin library whose manifest has been read. Nothing of it runs yet.
pub struct Library {
    path: PathBuf,
    manifest: PluginManifest,
    create: CreateFn,
    send: SendFn,
    destroy: DestroyFn,
}

impl Library {
    /// Load `path` and read the manifest. Fails for files that are not V1 plugin libraries.
    pub fn open(path: &Path) -> Result<Library, String> {
        // SAFETY: loading runs the library's initializers. Plugin files are trusted like
        // programs the user installed; files of other programs are not passed here (only
        // plugin folders and `ogm_plugin_*` files next to the executable are searched).
        let lib = unsafe { libloading::Library::new(path) }.map_err(|e| e.to_string())?;
        // SAFETY: by the ABI contract the symbol has the type of the V1 entry function.
        let find = |name: &str| unsafe { lib.get::<EntryV1>(name.as_bytes()) }.map(|s| *s);
        let entry = match find(ENTRY_V1) {
            Ok(entry) => entry,
            Err(_) => {
                let Ok(entry) = find(FORMER_ENTRY_V1) else {
                    return Err(format!("not an OGM plugin library (no `{ENTRY_V1}`)"));
                };
                tracing::warn!(
                    "{}: built for OpenPeripheralsManager. It still works; rebuild it with \
                     ogm-plugin-sdk",
                    path.display()
                );
                entry
            }
        };
        // From here on the library's code has run: keep it loaded whatever happens.
        std::mem::forget(lib);
        // SAFETY: the entry function takes no arguments and starts nothing.
        let table = unsafe { entry() };
        if table.is_null() {
            return Err(format!(
                "`{ENTRY_V1}` returned no plugin (a library contains exactly one: one crate \
                 that uses an export macro of ogm-plugin-sdk)"
            ));
        }
        // SAFETY: a non-null result points to the library's table, valid while it is loaded
        // (forever). `struct_size` comes first in every version; the whole V1 table is only
        // read when it is at least that large.
        let table: OgmPluginV1 = unsafe {
            if (*table).struct_size < OgmPluginV1::SIZE {
                return Err("plugin table too small".into());
            }
            *table
        };
        let (Some(create), Some(send), Some(destroy)) = (table.create, table.send, table.destroy)
        else {
            return Err("plugin table without functions".into());
        };
        if table.manifest.is_null() {
            return Err("plugin without manifest".into());
        }
        // SAFETY: the manifest is `manifest_len` bytes, valid while the library is loaded.
        let json = unsafe { std::slice::from_raw_parts(table.manifest, table.manifest_len) };
        let manifest =
            serde_json::from_slice(json).map_err(|e| format!("invalid plugin manifest: {e}"))?;
        Ok(Library {
            path: path.to_path_buf(),
            manifest,
            create,
            send,
            destroy,
        })
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn manifest(&self) -> &PluginManifest {
        &self.manifest
    }

    /// Start the plugin and initialize it over the protocol (`plugin.init`). The plugin
    /// stops when the returned value is dropped.
    pub async fn create(&self, init: PluginInit) -> Result<RemotePlugin, PluginError> {
        let mut remote = self.start()?;
        remote.init(init).await?;
        Ok(remote)
    }

    /// Create the instance and connect it to a `RemotePlugin`. Needs a tokio runtime.
    fn start(&self) -> Result<RemotePlugin, PluginError> {
        // Messages for the plugin go straight to its `send`, once the instance exists (the
        // host sends nothing before `create` returns).
        let slot: Arc<OnceLock<Arc<Instance>>> = Arc::new(OnceLock::new());
        let target = slot.clone();
        let (remote, incoming) = RemotePlugin::over_messages(self.manifest.clone(), move |msg| {
            target.get().is_some_and(|instance| instance.send(&msg))
        });
        let ctx = Box::into_raw(Box::new(HostCtx {
            incoming: Mutex::new(Some(Arc::new(incoming))),
        }));
        let host = OgmHostV1 {
            struct_size: OgmHostV1::SIZE,
            ctx: ctx.cast(),
            message: Some(host_message),
        };
        // SAFETY: `host` is valid for the call and copied by the plugin; `ctx` stays valid
        // until `destroy` returns (freed in `Instance::stop`).
        let instance = unsafe { (self.create)(&host) };
        if instance.is_null() {
            // SAFETY: the plugin did not start, so it does not hold `ctx`.
            drop(unsafe { Box::from_raw(ctx) });
            return Err(PluginError::Other(
                "the plugin library did not start (it may already run in this process)".into(),
            ));
        }
        let instance = Arc::new(Instance {
            instance,
            send: self.send,
            destroy: self.destroy,
            ctx,
            life: Mutex::new(Life {
                alive: true,
                sending: 0,
            }),
            idle: Condvar::new(),
        });
        let _ = slot.set(instance.clone());
        Ok(remote.keep_alive(Running(instance)))
    }
}

/// What the plugin's `message` callback gets as `ctx`.
struct HostCtx {
    /// The receiving side of the plugin's connection; `None` once the plugin said it
    /// stopped. Not locked while a message is handled: handling may nest (the plugin's
    /// `message` → the host → its `send` → the plugin → `message`).
    incoming: Mutex<Option<Arc<Incoming>>>,
}

unsafe extern "C" fn host_message(ctx: *mut c_void, msg: *const u8, len: usize) {
    let _ = catch_unwind(|| {
        if ctx.is_null() {
            return;
        }
        // SAFETY: `ctx` is the `HostCtx` given to `create`, alive until `destroy` returns,
        // and the plugin only calls this before that.
        let host = unsafe { &*ctx.cast::<HostCtx>() };
        let mut slot = host.incoming.lock().unwrap_or_else(|e| e.into_inner());
        if msg.is_null() {
            // The plugin stopped serving (e.g. the process it forwards to died): the
            // connection ends, so calls waiting for it fail instead of hanging.
            if let Some(incoming) = slot.take() {
                incoming.close();
            }
            return;
        }
        let Some(incoming) = slot.clone() else {
            return;
        };
        drop(slot);
        // SAFETY: `msg` is `len` bytes for this call.
        let bytes = unsafe { std::slice::from_raw_parts(msg, len) };
        let _inside = Inside::enter(ctx as usize);
        // Copied; routed on this thread (a response goes to its caller, a request of the
        // plugin is handled here until it has to wait).
        incoming.push(bytes.to_vec());
    });
}

thread_local! {
    /// The instances (by `ctx`) whose `send` or `message` this thread is in, innermost last.
    static INSIDE: std::cell::RefCell<Vec<usize>> = const { std::cell::RefCell::new(Vec::new()) };
}

/// This thread is in a call of the instance with the given `ctx`, until dropped.
struct Inside;

impl Inside {
    fn enter(ctx: usize) -> Inside {
        INSIDE.with(|i| i.borrow_mut().push(ctx));
        Inside
    }

    /// Whether this thread is in a call of the instance with `ctx`.
    fn contains(ctx: usize) -> bool {
        INSIDE.with(|i| i.borrow().contains(&ctx))
    }
}

impl Drop for Inside {
    fn drop(&mut self) {
        INSIDE.with(|i| i.borrow_mut().pop());
    }
}

/// A started plugin instance.
struct Instance {
    instance: *mut c_void,
    send: SendFn,
    destroy: DestroyFn,
    ctx: *mut HostCtx,
    life: Mutex<Life>,
    /// Signalled when the last `send` in progress returns.
    idle: Condvar,
}

struct Life {
    /// `false` once stopping: no `send` starts any more.
    alive: bool,
    /// `send` calls in progress (on any thread, nested ones included). `destroy` waits for
    /// none, so it never overlaps a `send`.
    sending: usize,
}

// SAFETY: the ABI allows `send` and `destroy` from any thread; `life` keeps them apart and
// prevents use after `destroy`. `ctx` is only freed after `destroy`.
unsafe impl Send for Instance {}
// SAFETY: as above.
unsafe impl Sync for Instance {}

impl Instance {
    fn life(&self) -> std::sync::MutexGuard<'_, Life> {
        self.life.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Hand the plugin a message; `false` once it is stopped. Runs the plugin's handler up
    /// to its first wait, and may nest (see [`HostCtx`]); no lock is held meanwhile.
    fn send(&self, msg: &[u8]) -> bool {
        {
            let mut life = self.life();
            if !life.alive {
                return false;
            }
            life.sending += 1;
        }
        {
            let _inside = Inside::enter(self.ctx as usize);
            // SAFETY: the instance is alive: `stop` waits for `sending` to drop to zero
            // before `destroy`. The plugin copies the message.
            unsafe { (self.send)(self.instance, msg.as_ptr(), msg.len()) };
        }
        let mut life = self.life();
        life.sending -= 1;
        if life.sending == 0 {
            self.idle.notify_all();
        }
        true
    }

    /// Stop the plugin (once): no more `send`, then `destroy` when no `send` is in
    /// progress. Blocks until it is destroyed, except when called from within this
    /// instance's own `send` or `message` (a handler of the plugin that drops the last
    /// reference to it): that call cannot wait for itself, so a thread of its own stops it.
    fn stop(self: &Arc<Self>) {
        {
            let mut life = self.life();
            if !life.alive {
                return;
            }
            life.alive = false;
        }
        if Inside::contains(self.ctx as usize) {
            let me = self.clone();
            std::thread::spawn(move || me.destroy());
            return;
        }
        self.destroy();
    }

    fn destroy(&self) {
        let mut life = self.life();
        while life.sending > 0 {
            life = self.idle.wait(life).unwrap_or_else(|e| e.into_inner());
        }
        drop(life);
        // Messages the host still has for the plugin (answers to its requests) are dropped
        // from here on instead of waiting for `destroy`.
        // SAFETY: the instance came from `create` and is destroyed once (only the caller
        // that cleared `alive` gets here); no `send` runs or follows. `destroy` returns
        // only when the plugin no longer calls `host_message`, so `ctx` can be freed after.
        unsafe {
            (self.destroy)(self.instance);
            drop(Box::from_raw(self.ctx));
        }
    }
}

/// Stops the plugin when the `RemotePlugin` holding it is dropped.
struct Running(Arc<Instance>);

impl Drop for Running {
    fn drop(&mut self) {
        // Blocks while the plugin closes its devices (bounded by the SDK). The plugin does
        // not need the host meanwhile: its pending requests to the host fail at once.
        self.0.stop();
    }
}
