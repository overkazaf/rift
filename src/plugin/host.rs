use super::{
    append_capped_bytes, checked_guest_range, push_capped_log, PluginState, MAX_LOG_MESSAGES,
    MAX_LOG_MSG_BYTES, MAX_OUTPUT_BYTES,
};
use wasmtime::{Caller, Linker};

pub fn register(linker: &mut Linker<PluginState>) -> wasmtime::Result<()> {
    linker.func_wrap("rift", "term_cols", |caller: Caller<'_, PluginState>| -> i32 {
        caller.data().term_cols
    })?;

    linker.func_wrap("rift", "term_rows", |caller: Caller<'_, PluginState>| -> i32 {
        caller.data().term_rows
    })?;

    linker.func_wrap("rift", "term_cursor_row", |caller: Caller<'_, PluginState>| -> i32 {
        caller.data().cursor_row
    })?;

    linker.func_wrap("rift", "term_cursor_col", |caller: Caller<'_, PluginState>| -> i32 {
        caller.data().cursor_col
    })?;

    linker.func_wrap("rift", "term_write", |mut caller: Caller<'_, PluginState>, ptr: i32, len: i32| {
        if let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) {
            let data = memory.data(&caller);
            if let Some(range) = checked_guest_range(ptr, len, data.len()) {
                if let Some(slice) = data.get(range) {
                    let bytes = slice.to_vec();
                    append_capped_bytes(&mut caller.data_mut().output_buffer, &bytes, MAX_OUTPUT_BYTES);
                }
            } else {
                log::warn!("[plugin] term_write ignored out-of-bounds slice ptr={ptr} len={len}");
            }
        }
    })?;

    linker.func_wrap("rift", "term_log", |mut caller: Caller<'_, PluginState>, ptr: i32, len: i32| {
        if let Some(memory) = caller.get_export("memory").and_then(|e| e.into_memory()) {
            let data = memory.data(&caller);
            if let Some(range) = checked_guest_range(ptr, len, data.len()) {
                if let Some(slice) = data.get(range) {
                    let msg = String::from_utf8_lossy(slice).into_owned();
                    push_capped_log(&mut caller.data_mut().log_buffer, msg, MAX_LOG_MESSAGES, MAX_LOG_MSG_BYTES);
                }
            } else {
                log::warn!("[plugin] term_log ignored out-of-bounds slice ptr={ptr} len={len}");
            }
        }
    })?;

    Ok(())
}
