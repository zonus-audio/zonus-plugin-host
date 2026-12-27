//! A VST3 instance's state: the component's bytes and, from a separate controller that keeps a state
//! of its own, the controller's.

use super::com::MemoryStream;
use super::instance::Vst3Instance;
use vst3::ComWrapper;
use vst3::Steinberg::Vst::*;
use vst3::Steinberg::*;
use zonus_plugin_api::{Notification, PluginError, PluginInstance, PluginResult, PluginState};

impl Vst3Instance {
    fn state_of(get: impl FnOnce(*mut IBStream) -> tresult) -> Option<Vec<u8>> {
        let stream = ComWrapper::new(MemoryStream::default());
        let s = stream.to_com_ptr::<IBStream>()?;
        (get(s.as_ptr()) == kResultOk).then(|| stream.bytes())
    }

    /// Hands `bytes` to `set` as a stream.
    fn give(bytes: &[u8], set: impl FnOnce(*mut IBStream) -> tresult) -> tresult {
        let stream = ComWrapper::new(MemoryStream::with(bytes));
        stream
            .to_com_ptr::<IBStream>()
            .map_or(kResultFalse, |s| set(s.as_ptr()))
    }

    pub(crate) fn save(&mut self) -> PluginResult<PluginState> {
        let component =
            Self::state_of(|s| unsafe { self.component.getState(s) }).ok_or_else(|| {
                PluginError::BadState(format!("{} failed to save its state", self.name()))
            })?;
        let mut state = PluginState::new().with(PluginState::COMPONENT, component);
        if let (Some(c), true) = (&self.controller, self.separate())
            && let Some(bytes) = Self::state_of(|s| unsafe { c.getState(s) })
        {
            state.set(PluginState::CONTROLLER, bytes);
        }
        Ok(state)
    }

    pub(crate) fn load(&mut self, state: &PluginState) -> PluginResult<()> {
        let component = state.require(PluginState::COMPONENT)?;
        let controller = state
            .get(PluginState::CONTROLLER)
            .filter(|_| self.controller.is_some() && self.separate());
        // The halves are taken one after the other: the component goes back when the controller
        // then refuses its own.
        let before = controller.and_then(|_| self.save().ok());
        self.give_component(component)?;
        if let Some(bytes) = controller
            && let Err(why) = self.give_controller(bytes)
        {
            if let Some(before) = before {
                if let Some(bytes) = before.get(PluginState::COMPONENT) {
                    let _ = self.give_component(bytes);
                }
                if let Some(bytes) = before.get(PluginState::CONTROLLER) {
                    let _ = self.give_controller(bytes);
                }
            }
            return Err(why);
        }
        // A load moves parameters without naming them: each is read again and announced.
        for info in self.params.infos.clone() {
            if let Some(value) = self.param_value(info.id) {
                self.pending
                    .push(Notification::ParamValue { id: info.id, value });
            }
        }
        Ok(())
    }

    /// The component's half, which the controller then follows.
    fn give_component(&self, bytes: &[u8]) -> PluginResult<()> {
        if Self::give(bytes, |s| unsafe { self.component.setState(s) }) != kResultOk {
            return Err(self.refused("state", bytes));
        }
        if let Some(c) = &self.controller {
            Self::give(bytes, |s| unsafe { c.setComponentState(s) });
        }
        Ok(())
    }

    fn give_controller(&self, bytes: &[u8]) -> PluginResult<()> {
        let Some(c) = &self.controller else {
            return Ok(());
        };
        let result = Self::give(bytes, |s| unsafe { c.setState(s) });
        // A controller that writes a state and does not read one: nothing is wrong with the state.
        if result == kResultOk || result == kNotImplemented {
            Ok(())
        } else {
            Err(self.refused("controller state", bytes))
        }
    }

    fn refused(&self, what: &str, bytes: &[u8]) -> PluginError {
        PluginError::BadState(format!(
            "{} refused the {what} it was given ({} bytes)",
            self.name(),
            bytes.len()
        ))
    }
}
