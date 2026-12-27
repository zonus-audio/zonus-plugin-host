//! Parameters and state of a CLAP instance: reading, formatting, flushing, saving, loading.

use super::events::{InputEvents, OutputEvents};
use super::instance::ClapInstance;
use super::params::ParamTable;
use std::ffi::{CString, c_void};
use std::sync::Arc;
use std::sync::atomic::Ordering;
use zonus_clap_sys::*;
use zonus_plugin_api::{Notification, ParamId, PluginError, PluginResult, PluginState};

/// What a state is for (`clap.state-context`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateContext {
    Preset,
    /// Copying a plugin to another slot.
    Duplicate,
    Project,
}

impl StateContext {
    fn raw(self) -> u32 {
        match self {
            StateContext::Preset => CLAP_STATE_CONTEXT_FOR_PRESET,
            StateContext::Duplicate => CLAP_STATE_CONTEXT_FOR_DUPLICATE,
            StateContext::Project => CLAP_STATE_CONTEXT_FOR_PROJECT,
        }
    }
}

impl ClapInstance {
    fn params_ext(&self) -> Option<&clap_plugin_params> {
        unsafe { self.exts.params.as_ref() }
    }

    /// The plugin's own current value, not an assumed default: a plugin is entitled to come up
    /// somewhere else.
    pub(crate) fn read_param(&self, id: ParamId) -> Option<f64> {
        let get = self.params_ext()?.get_value?;
        let mut v = 0.0;
        unsafe { get(self.plugin, id.0, &mut v) }.then_some(v)
    }

    /// The plugin's formatting; the number itself when it declines (an empty string would read
    /// as "this parameter has no value").
    pub(crate) fn text_of(&self, id: ParamId, value: f64) -> String {
        let mut buf = [0 as std::ffi::c_char; CLAP_NAME_SIZE as usize * 2];
        let ok = self
            .params_ext()
            .and_then(|p| p.value_to_text)
            .is_some_and(|f| unsafe {
                f(self.plugin, id.0, value, buf.as_mut_ptr(), buf.len() as u32)
            });
        if ok {
            let bytes: Vec<u8> = buf
                .iter()
                .take_while(|c| **c != 0)
                .map(|c| *c as u8)
                .collect();
            return String::from_utf8_lossy(&bytes).into_owned();
        }
        format!("{value:.3}")
    }

    pub(crate) fn value_of_text(&self, id: ParamId, text: &str) -> Option<f64> {
        let f = self.params_ext()?.text_to_value?;
        let text = CString::new(text).ok()?;
        let mut v = 0.0;
        unsafe { f(self.plugin, id.0, text.as_ptr(), &mut v) }.then_some(v)
    }

    /// **While the plugin is processing, the block carries the change**: the spec says so ("if
    /// the plugin is processing, then the process() call will already achieve the parameter
    /// update"), and flush "must not be called concurrently to process()". So this is for every
    /// other moment, and there are more of those than it looks: between activation and the first
    /// block, and whenever the plugin is not activated at all. Without it a state saved then would
    /// miss the parameters moved since the last block.
    pub(crate) fn flush_if_not_processing(&mut self) {
        if self.started.load(Ordering::Acquire) {
            return;
        }
        let Some(flush) = self.params_ext().and_then(|p| p.flush) else {
            return;
        };
        let params = self.params.clone();
        let mut input = InputEvents::with_capacity(params.infos.len());
        params.drain_pending(|i, v| input.param_value(0, params.clap_id(i), params.cookies[i], v));
        if input.len() == 0 {
            return;
        }
        self.flush_out.clear();
        let mut out = OutputEvents {
            out: Some(&mut self.flush_out),
            params: &params,
            frames: 1,
        };
        let out_api = out.api();
        let in_api = input.api();
        let plugin = self.plugin;
        // [active ? audio-thread : main-thread]
        if self.activated.is_some() {
            self.ctx
                .as_audio_thread(|| unsafe { flush(plugin, in_api, &out_api) });
        } else {
            unsafe { flush(plugin, in_api, &out_api) };
        }
    }

    /// The plugin's parameter list changed. The list itself is read again only while inactive:
    /// the processor holds the table, and CLAP allows `CLAP_PARAM_RESCAN_ALL` only then.
    pub(crate) fn rescan_params(&mut self, flags: u32) {
        if self.activated.is_none() && flags & (CLAP_PARAM_RESCAN_ALL | CLAP_PARAM_RESCAN_INFO) != 0
        {
            let table = {
                let keys = self.param_keys();
                unsafe { ParamTable::read(self.plugin, self.exts.params.as_ref(), &keys) }
            };
            self.params = Arc::new(table);
        }
    }

    /// The plugin's state for a project: one part, `data`, exactly what plain `clap.state` wrote.
    /// `state-context`'s project kind is not interchangeable with it by the spec, and not every
    /// plugin offers it.
    pub(crate) fn save(&mut self) -> PluginResult<PluginState> {
        self.save_with(None)
    }

    pub(crate) fn load(&mut self, state: &PluginState) -> PluginResult<()> {
        self.load_with(state, None)
    }

    /// The state for a purpose: through `state-context` where the plugin offers it (a preset or a
    /// duplicate may legitimately leave things out), else the plain state.
    pub fn save_state_for(&mut self, context: StateContext) -> PluginResult<PluginState> {
        self.save_with(Some(context))
    }

    pub fn load_state_for(
        &mut self,
        state: &PluginState,
        context: StateContext,
    ) -> PluginResult<()> {
        self.load_with(state, Some(context))
    }

    fn save_with(&mut self, context: Option<StateContext>) -> PluginResult<PluginState> {
        // Anything moved but not yet delivered goes first: a plugin can only answer with what it
        // has been told.
        self.flush_if_not_processing();
        let mut bytes: Vec<u8> = Vec::new();
        unsafe extern "C" fn write(s: *const clap_ostream, buf: *const c_void, size: u64) -> i64 {
            if buf.is_null() {
                return -1;
            }
            let out = unsafe { &mut *((*s).ctx as *mut Vec<u8>) };
            out.extend_from_slice(unsafe {
                std::slice::from_raw_parts(buf.cast::<u8>(), size as usize)
            });
            size as i64
        }
        // A state is a stream, not a blob: the plugin writes as many pieces as it likes.
        let stream = clap_ostream {
            ctx: (&mut bytes as *mut Vec<u8>).cast(),
            write: Some(write),
        };
        let with_context =
            context.and_then(|c| Some((c, unsafe { self.exts.state_context.as_ref() }?.save?)));
        let ok = if let Some((c, save)) = with_context {
            unsafe { save(self.plugin, &stream, c.raw()) }
        } else if let Some(save) = unsafe { self.exts.state.as_ref() }.and_then(|s| s.save) {
            unsafe { save(self.plugin, &stream) }
        } else {
            return Err(PluginError::BadState(format!(
                "{} keeps no state",
                self.plugin_name()
            )));
        };
        // A half-written state is worse than none: restoring it would put the plugin somewhere it
        // has never been.
        if !ok {
            return Err(PluginError::BadState(format!(
                "{} failed to save its state",
                self.plugin_name()
            )));
        }
        Ok(PluginState::new().with(PluginState::DATA, bytes))
    }

    fn load_with(
        &mut self,
        state: &PluginState,
        context: Option<StateContext>,
    ) -> PluginResult<()> {
        let state = state.require(PluginState::DATA)?;
        struct Reader<'a> {
            data: &'a [u8],
            at: usize,
        }
        unsafe extern "C" fn read(s: *const clap_istream, buf: *mut c_void, size: u64) -> i64 {
            let r = unsafe { &mut *((*s).ctx as *mut Reader) };
            // 0 is the end, and the end is not an error; a short read is legal, the plugin asks
            // again.
            let n = (r.data.len() - r.at).min(size as usize);
            unsafe {
                std::ptr::copy_nonoverlapping(r.data.as_ptr().add(r.at), buf.cast::<u8>(), n)
            };
            r.at += n;
            n as i64
        }
        let mut reader = Reader { data: state, at: 0 };
        let stream = clap_istream {
            ctx: (&mut reader as *mut Reader).cast(),
            read: Some(read),
        };
        let with_context =
            context.and_then(|c| Some((c, unsafe { self.exts.state_context.as_ref() }?.load?)));
        let ok = if let Some((c, load)) = with_context {
            unsafe { load(self.plugin, &stream, c.raw()) }
        } else if let Some(load) = unsafe { self.exts.state.as_ref() }.and_then(|s| s.load) {
            unsafe { load(self.plugin, &stream) }
        } else {
            return Err(PluginError::BadState(format!(
                "{} keeps no state",
                self.plugin_name()
            )));
        };
        if !ok {
            return Err(PluginError::BadState(format!(
                "{} refused the state it was given ({} bytes)",
                self.plugin_name(),
                state.len()
            )));
        }
        // Loading a state moves parameters without naming them, so every one is read again and
        // announced: a mixer strip still showing the values from before is the classic symptom
        // of a host that skipped this.
        for info in self.params.infos.clone() {
            if let Some(value) = self.read_param(info.id) {
                self.pending
                    .push(Notification::ParamValue { id: info.id, value });
            }
        }
        Ok(())
    }
}
