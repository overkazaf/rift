#[cfg(feature = "plugins")]
mod host;

use std::ops::Range;
use std::path::PathBuf;

/// Maximum bytes a plugin may buffer for PTY writes in a single hook invocation.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) const MAX_OUTPUT_BYTES: usize = 64 * 1024;
/// Maximum log entries a plugin may emit in a single hook invocation.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) const MAX_LOG_MESSAGES: usize = 256;
/// Maximum byte length of a single plugin log message.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) const MAX_LOG_MSG_BYTES: usize = 4 * 1024;
/// Maximum byte length of a NUL-terminated metadata string read from guest memory.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) const MAX_PLUGIN_STR_BYTES: usize = 1024;
/// Per-call WASM instruction fuel budget so an infinite loop cannot freeze the UI thread.
#[cfg(feature = "plugins")]
const DEFAULT_CALL_FUEL: u64 = 10_000_000;
/// Hard per-plugin linear memory cap (16 MiB) enforced via Wasmtime `StoreLimits`.
#[cfg(feature = "plugins")]
const MAX_PLUGIN_MEMORY_BYTES: usize = 16 * 1024 * 1024;

/// Checked conversion of a WASM `(ptr, len)` pair into a valid byte range
/// inside a linear memory buffer of length `mem_len`. Rejects negative
/// offsets/lengths, arithmetic overflow, and out-of-bounds slices.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) fn checked_guest_range(ptr: i32, len: i32, mem_len: usize) -> Option<Range<usize>> {
    let start = usize::try_from(ptr).ok()?;
    let count = usize::try_from(len).ok()?;
    let end = start.checked_add(count)?;
    (end <= mem_len).then_some(start..end)
}

/// Clamp a validated guest byte range to at most `max_bytes` BEFORE copying
/// out of linear memory, preventing a single guest call from triggering a
/// huge host allocation.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) fn clamp_guest_range(range: Range<usize>, max_bytes: usize) -> Range<usize> {
    let take = range.len().min(max_bytes);
    range.start..range.start.saturating_add(take)
}

/// Checked read of a NUL-terminated UTF-8 string starting at `ptr` in guest
/// memory, bounded by `max_bytes`.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) fn read_cstr_bounded(mem: &[u8], ptr: i32, max_bytes: usize) -> Option<String> {
    if ptr <= 0 {
        return None;
    }
    let start = usize::try_from(ptr).ok()?;
    let tail = mem.get(start..)?;
    let window = &tail[..tail.len().min(max_bytes)];
    let end = window.iter().position(|&b| b == 0).unwrap_or(window.len());
    String::from_utf8(window[..end].to_vec()).ok()
}

/// Append `data` into `buf`, clamping total length to `cap` bytes.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) fn append_capped_bytes(buf: &mut Vec<u8>, data: &[u8], cap: usize) {
    let avail = cap.saturating_sub(buf.len());
    if avail == 0 {
        return;
    }
    buf.extend_from_slice(&data[..data.len().min(avail)]);
}

/// Push `msg` into `logs` if under `max_msgs`, truncating `msg` on a valid
/// UTF-8 char boundary if longer than `max_msg_bytes`.
#[cfg_attr(not(feature = "plugins"), allow(dead_code))]
pub(crate) fn push_capped_log(logs: &mut Vec<String>, mut msg: String, max_msgs: usize, max_msg_bytes: usize) {
    if logs.len() >= max_msgs {
        return;
    }
    if msg.len() > max_msg_bytes {
        let mut cut = max_msg_bytes;
        while cut > 0 && !msg.is_char_boundary(cut) {
            cut -= 1;
        }
        msg.truncate(cut);
    }
    logs.push(msg);
}

pub struct PluginMeta {
    pub name: String,
    pub version: String,
}

#[derive(Debug)]
pub enum PluginError {
    LoadFailed(String),
    InitFailed(String),
    RuntimeError(String),
}

impl std::fmt::Display for PluginError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::LoadFailed(e) => write!(f, "plugin load failed: {e}"),
            Self::InitFailed(e) => write!(f, "plugin init failed: {e}"),
            Self::RuntimeError(e) => write!(f, "plugin runtime error: {e}"),
        }
    }
}

// ── Feature-gated implementation ──

#[cfg(feature = "plugins")]
pub(crate) struct PluginState {
    pub output_buffer: Vec<u8>,
    pub log_buffer: Vec<String>,
    pub term_cols: i32,
    pub term_rows: i32,
    pub cursor_row: i32,
    pub cursor_col: i32,
    pub limits: wasmtime::StoreLimits,
}

#[cfg(feature = "plugins")]
impl Default for PluginState {
    fn default() -> Self {
        let limits = wasmtime::StoreLimitsBuilder::new()
            .memory_size(MAX_PLUGIN_MEMORY_BYTES)
            .table_elements(10_000)
            .instances(4)
            .memories(2)
            .tables(4)
            .build();
        Self {
            output_buffer: Vec::new(),
            log_buffer: Vec::new(),
            term_cols: 80,
            term_rows: 24,
            cursor_row: 0,
            cursor_col: 0,
            limits,
        }
    }
}

#[cfg(feature = "plugins")]
struct LoadedPlugin {
    meta: PluginMeta,
    store: wasmtime::Store<PluginState>,
    instance: wasmtime::Instance,
}

#[cfg(not(feature = "plugins"))]
struct LoadedPlugin {
    meta: PluginMeta,
    #[allow(dead_code)]
    path: PathBuf,
}

pub struct PluginManager {
    #[cfg(feature = "plugins")]
    engine: Result<wasmtime::Engine, String>,
    plugins: Vec<LoadedPlugin>,
}

impl PluginManager {
    pub fn new() -> Self {
        #[cfg(feature = "plugins")]
        let engine = {
            let mut cfg = wasmtime::Config::new();
            cfg.consume_fuel(true);
            wasmtime::Engine::new(&cfg).map_err(|e| {
                let msg = format!("failed to initialize fuel-metered wasm engine: {e}");
                log::error!("[plugin] {msg}");
                msg
            })
        };
        Self {
            #[cfg(feature = "plugins")]
            engine,
            plugins: Vec::new(),
        }
    }

    /// Fallible constructor that returns an error immediately if fuel metering
    /// cannot be enabled on the WASM engine.
    #[allow(dead_code)]
    pub fn try_new() -> Result<Self, PluginError> {
        let mgr = Self::new();
        #[cfg(feature = "plugins")]
        if let Err(ref e) = mgr.engine {
            return Err(PluginError::InitFailed(e.clone()));
        }
        Ok(mgr)
    }

    pub fn list(&self) -> Vec<&PluginMeta> {
        self.plugins.iter().map(|p| &p.meta).collect()
    }

    pub fn plugin_count(&self) -> usize {
        self.plugins.len()
    }

    #[cfg(not(feature = "plugins"))]
    pub fn load(&mut self, path: PathBuf) -> Result<(), PluginError> {
        let _ = path;
        Err(PluginError::LoadFailed(
            "plugin support not compiled (enable with --features plugins)".into(),
        ))
    }

    #[cfg(feature = "plugins")]
    pub fn load(&mut self, path: PathBuf) -> Result<(), PluginError> {
        use wasmtime::*;

        let engine = self
            .engine
            .as_ref()
            .map_err(|e| PluginError::LoadFailed(e.clone()))?;

        let module = Module::from_file(engine, &path)
            .map_err(|e| PluginError::LoadFailed(format!("{}: {e}", path.display())))?;

        let mut store = Store::new(engine, PluginState::default());
        store.limiter(|state| &mut state.limits);
        store
            .set_fuel(DEFAULT_CALL_FUEL)
            .map_err(|e| PluginError::InitFailed(format!("failed to set fuel: {e}")))?;
        let mut linker = Linker::new(engine);

        host::register(&mut linker)
            .map_err(|e| PluginError::LoadFailed(format!("host registration: {e}")))?;

        let instance = linker.instantiate(&mut store, &module)
            .map_err(|e| PluginError::LoadFailed(format!("instantiation: {e}")))?;

        // Call init() if exported
        if let Ok(init) = instance.get_typed_func::<(), i32>(&mut store, "init") {
            store
                .set_fuel(DEFAULT_CALL_FUEL)
                .map_err(|e| PluginError::InitFailed(format!("failed to set fuel: {e}")))?;
            let rc = init.call(&mut store, ())
                .map_err(|e| PluginError::InitFailed(e.to_string()))?;
            if rc != 0 {
                return Err(PluginError::InitFailed(format!("init() returned {rc}")));
            }
        }

        // Flush logs and discard any buffered PTY writes from init() so they do
        // not leak into the first unrelated hook invocation.
        for msg in store.data().log_buffer.iter() {
            log::info!("[plugin] {msg}");
        }
        store.data_mut().log_buffer.clear();
        store.data_mut().output_buffer.clear();

        // Read plugin name/version from exports (optional)
        let name = read_plugin_string(&instance, &mut store, "plugin_name")
            .unwrap_or_else(|| path.file_stem().map(|s| s.to_string_lossy().into()).unwrap_or_default());
        let version = read_plugin_string(&instance, &mut store, "plugin_version")
            .unwrap_or_else(|| "0.0.0".into());

        // Flush any logs emitted inside `plugin_name()` / `plugin_version()` and
        // clear both buffers so metadata queries cannot leak bytes into hooks.
        for msg in store.data().log_buffer.iter() {
            log::info!("[plugin] {msg}");
        }
        store.data_mut().log_buffer.clear();
        store.data_mut().output_buffer.clear();

        log::info!("Loaded plugin: {name} v{version} ({})", path.display());

        self.plugins.push(LoadedPlugin {
            meta: PluginMeta { name, version },
            store,
            instance,
        });

        Ok(())
    }

    pub fn update_term_state(&mut self, cols: usize, rows: usize, cursor_row: usize, cursor_col: usize) {
        #[cfg(feature = "plugins")]
        for plugin in &mut self.plugins {
            let state = plugin.store.data_mut();
            state.term_cols = cols as i32;
            state.term_rows = rows as i32;
            state.cursor_row = cursor_row as i32;
            state.cursor_col = cursor_col as i32;
        }
        #[cfg(not(feature = "plugins"))]
        { let _ = (cols, rows, cursor_row, cursor_col); }
    }

    pub fn on_output(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        #[allow(unused_mut)]
        let mut responses = Vec::new();
        #[cfg(feature = "plugins")]
        for plugin in &mut self.plugins {
            if let Some(pty_data) = call_data_hook(plugin, "on_output", data) {
                if !pty_data.is_empty() {
                    responses.push(pty_data);
                }
            }
        }
        #[cfg(not(feature = "plugins"))]
        { let _ = data; }
        responses
    }

    pub fn on_key(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        #[allow(unused_mut)]
        let mut responses = Vec::new();
        #[cfg(feature = "plugins")]
        for plugin in &mut self.plugins {
            if let Some(pty_data) = call_data_hook(plugin, "on_key", data) {
                if !pty_data.is_empty() {
                    responses.push(pty_data);
                }
            }
        }
        #[cfg(not(feature = "plugins"))]
        { let _ = data; }
        responses
    }
}

// ── Plugin calling helpers (feature-gated) ──

#[cfg(feature = "plugins")]
fn call_data_hook(plugin: &mut LoadedPlugin, func_name: &str, data: &[u8]) -> Option<Vec<u8>> {
    plugin.store.data_mut().log_buffer.clear();
    plugin.store.data_mut().output_buffer.clear();
    if data.is_empty() {
        return Some(Vec::new());
    }

    let hook = plugin
        .instance
        .get_typed_func::<(i32, i32), ()>(&mut plugin.store, func_name)
        .ok()?;

    // Allocate guest memory via exported malloc
    let malloc = plugin
        .instance
        .get_typed_func::<i32, i32>(&mut plugin.store, "malloc")
        .ok()?;

    let len = i32::try_from(data.len()).ok()?;
    let _ = plugin.store.set_fuel(DEFAULT_CALL_FUEL);
    let ptr = match malloc.call(&mut plugin.store, len) {
        Ok(p) if p > 0 => p,
        _ => {
            plugin.store.data_mut().log_buffer.clear();
            plugin.store.data_mut().output_buffer.clear();
            return None;
        }
    };
    // Discard any unexpected host writes performed inside `malloc`.
    plugin.store.data_mut().log_buffer.clear();
    plugin.store.data_mut().output_buffer.clear();

    // Write data to guest memory (checked bounds; never panic on bogus guest ptr)
    let copied = (|| -> Option<()> {
        let memory = plugin.instance.get_memory(&mut plugin.store, "memory")?;
        let mem_bytes = memory.data_mut(&mut plugin.store);
        let range = checked_guest_range(ptr, len, mem_bytes.len())?;
        mem_bytes.get_mut(range)?.copy_from_slice(data);
        Some(())
    })();
    if copied.is_none() {
        if let Ok(free) = plugin.instance.get_typed_func::<(i32, i32), ()>(&mut plugin.store, "free") {
            let _ = plugin.store.set_fuel(DEFAULT_CALL_FUEL);
            let _ = free.call(&mut plugin.store, (ptr, len));
        }
        plugin.store.data_mut().log_buffer.clear();
        plugin.store.data_mut().output_buffer.clear();
        return None;
    }

    // Call the hook with a fresh fuel budget
    let _ = plugin.store.set_fuel(DEFAULT_CALL_FUEL);
    let hook_ok = match hook.call(&mut plugin.store, (ptr, len)) {
        Ok(()) => true,
        Err(e) => {
            log::warn!("[plugin] {func_name} error: {e}");
            false
        }
    };

    // Drain output buffer before calling `free` (discarding partial output if the hook trapped).
    let output = if hook_ok {
        std::mem::take(&mut plugin.store.data_mut().output_buffer)
    } else {
        plugin.store.data_mut().output_buffer.clear();
        Vec::new()
    };

    // Free guest memory
    if let Ok(free) = plugin.instance.get_typed_func::<(i32, i32), ()>(&mut plugin.store, "free") {
        let _ = plugin.store.set_fuel(DEFAULT_CALL_FUEL);
        let _ = free.call(&mut plugin.store, (ptr, len));
    }
    plugin.store.data_mut().output_buffer.clear();

    // Flush logs
    for msg in plugin.store.data().log_buffer.iter() {
        log::info!("[plugin] {msg}");
    }
    plugin.store.data_mut().log_buffer.clear();

    Some(output)
}

#[cfg(feature = "plugins")]
fn read_plugin_string(
    instance: &wasmtime::Instance,
    store: &mut wasmtime::Store<PluginState>,
    func_name: &str,
) -> Option<String> {
    let func = instance.get_typed_func::<(), i32>(&mut *store, func_name).ok()?;
    let _ = store.set_fuel(DEFAULT_CALL_FUEL);
    let ptr = func.call(&mut *store, ()).ok()?;
    let memory = instance.get_memory(&mut *store, "memory")?;
    read_cstr_bounded(memory.data(&*store), ptr, MAX_PLUGIN_STR_BYTES)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checked_guest_range_rejects_negative_overflow_and_oob() {
        assert_eq!(checked_guest_range(0, 0, 16), Some(0..0));
        assert_eq!(checked_guest_range(4, 12, 16), Some(4..16));
        assert_eq!(checked_guest_range(-1, 4, 16), None);
        assert_eq!(checked_guest_range(4, -1, 16), None);
        assert_eq!(checked_guest_range(i32::MAX, i32::MAX, 1024), None);
        assert_eq!(checked_guest_range(10, 7, 16), None);
    }

    #[test]
    fn read_cstr_bounded_handles_negative_oob_and_missing_nul() {
        let mem = b"\0hello\0worldwithoutnul";
        assert_eq!(read_cstr_bounded(mem, 0, 64), None);
        assert_eq!(read_cstr_bounded(mem, -5, 64), None);
        assert_eq!(read_cstr_bounded(mem, 100, 64), None);
        assert_eq!(read_cstr_bounded(mem, 1, 64), Some("hello".into()));
        assert_eq!(read_cstr_bounded(mem, 7, 5), Some("world".into()));
    }

    #[test]
    fn output_and_log_buffers_enforce_caps() {
        let mut out = Vec::new();
        append_capped_bytes(&mut out, &vec![b'x'; MAX_OUTPUT_BYTES + 100], MAX_OUTPUT_BYTES);
        assert_eq!(out.len(), MAX_OUTPUT_BYTES);
        append_capped_bytes(&mut out, b"more", MAX_OUTPUT_BYTES);
        assert_eq!(out.len(), MAX_OUTPUT_BYTES);

        let mut logs = Vec::new();
        // Multi-byte char truncation stays on a valid UTF-8 boundary.
        let big = "中".repeat(MAX_LOG_MSG_BYTES);
        push_capped_log(&mut logs, big, MAX_LOG_MESSAGES, MAX_LOG_MSG_BYTES);
        assert_eq!(logs.len(), 1);
        assert!(logs[0].len() <= MAX_LOG_MSG_BYTES);
        for _ in 0..(MAX_LOG_MESSAGES + 50) {
            push_capped_log(&mut logs, "ok".into(), MAX_LOG_MESSAGES, MAX_LOG_MSG_BYTES);
        }
        assert_eq!(logs.len(), MAX_LOG_MESSAGES);
    }

    #[test]
    fn clamp_guest_range_caps_copy_size_before_allocation() {
        assert_eq!(clamp_guest_range(10..10_000_000, MAX_OUTPUT_BYTES), 10..10 + MAX_OUTPUT_BYTES);
        assert_eq!(clamp_guest_range(10..20, MAX_OUTPUT_BYTES), 10..20);
        assert_eq!(clamp_guest_range(10..100, 0), 10..10);
    }

    #[cfg(feature = "plugins")]
    #[test]
    fn wat_plugin_lifecycle_host_imports_fuel_metering_and_buffer_isolation() {
        let dir = std::env::temp_dir().join(format!("rift-plugin-wat-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        let wat = r#"(module
          (import "rift" "term_cols" (func $term_cols (result i32)))
          (import "rift" "term_rows" (func $term_rows (result i32)))
          (import "rift" "term_write" (func $term_write (param i32 i32)))
          (import "rift" "term_log" (func $term_log (param i32 i32)))
          (memory (export "memory") 1)
          (data (i32.const 16) "wat-test-plugin\00")
          (data (i32.const 48) "1.2.3\00")
          (data (i32.const 64) "init-ok")
          (data (i32.const 80) "leaked-write")
          (data (i32.const 112) "pong")
          (func (export "init") (result i32)
            (call $term_log (i32.const 64) (i32.const 7))
            (call $term_write (i32.const 80) (i32.const 12))
            (drop (call $term_rows))
            (i32.sub (call $term_cols) (call $term_cols))
          )
          (func (export "plugin_name") (result i32)
            (call $term_log (i32.const 64) (i32.const 7))
            (call $term_write (i32.const 80) (i32.const 12))
            (i32.const 16)
          )
          (func (export "plugin_version") (result i32)
            (call $term_write (i32.const 80) (i32.const 12))
            (i32.const 48)
          )
          (func (export "malloc") (param $sz i32) (result i32)
            (if (result i32) (i32.le_s (local.get $sz) (i32.const 0))
              (then (i32.const 0))
              (else (i32.const 256))
            )
          )
          (func (export "free") (param i32 i32))
          (func (export "on_output") (param $ptr i32) (param $len i32)
            (call $term_log (local.get $ptr) (local.get $len))
            (if (i32.gt_s (local.get $len) (i32.const 0))
              (then
                (if (i32.eq (i32.load8_u (local.get $ptr)) (i32.const 33))
                  (then
                    (call $term_write (i32.const 80) (i32.const 12))
                    (loop $inf
                      (br $inf)
                    )
                  )
                  (else
                    (call $term_write (i32.const 112) (i32.const 4))
                  )
                )
              )
            )
          )
        )"#;
        let plugin_path = dir.join("good.wat");
        std::fs::write(&plugin_path, wat).unwrap();

        let mut mgr = PluginManager::try_new().expect("fuel-metered engine");
        mgr.load(plugin_path).expect("WAT plugin loads cleanly");
        assert_eq!(mgr.plugin_count(), 1);
        assert_eq!(mgr.list()[0].name, "wat-test-plugin");
        assert_eq!(mgr.list()[0].version, "1.2.3");

        mgr.update_term_state(120, 40, 5, 10);

        // Empty slice short-circuits without invoking malloc(0) or leaking init/plugin_name writes.
        assert!(mgr.on_output(b"").is_empty());

        // Normal hook call echoes "pong" cleanly with zero leaked bytes from init/plugin_name.
        assert_eq!(mgr.on_output(b"ping"), vec![b"pong".to_vec()]);

        // Fuel exhaustion traps infinite loop in on_output ("!spin") and discards partial term_write.
        assert!(mgr.on_output(b"!spin").is_empty());

        // Subsequent hook call still works with fresh fuel and clean buffers.
        assert_eq!(mgr.on_output(b"again"), vec![b"pong".to_vec()]);

        // OOB malloc plugin does not panic or leak buffers.
        let oob_wat = r#"(module
          (memory (export "memory") 1)
          (func (export "malloc") (param i32) (result i32) (i32.const 65530))
          (func (export "free") (param i32 i32))
          (func (export "on_output") (param i32 i32))
        )"#;
        let oob_path = dir.join("oob.wat");
        std::fs::write(&oob_path, oob_wat).unwrap();
        let mut oob_mgr = PluginManager::try_new().unwrap();
        oob_mgr.load(oob_path).unwrap();
        assert!(oob_mgr.on_output(b"0123456789abcdef").is_empty());

        // Infinite loop in init() fails load with InitFailed via fuel metering.
        let inf_init_wat = r#"(module
          (func (export "init") (result i32)
            (loop $inf (br $inf))
            (i32.const 0)
          )
        )"#;
        let inf_path = dir.join("inf_init.wat");
        std::fs::write(&inf_path, inf_init_wat).unwrap();
        assert!(matches!(
            mgr.load(inf_path),
            Err(PluginError::InitFailed(_))
        ));

        let _ = std::fs::remove_dir_all(&dir);
    }
}
