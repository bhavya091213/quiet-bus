//! Saves and restores a VST3 plugin as one block of bytes.

use vst3::ComWrapper;
use vst3::Steinberg::Vst::{IComponentTrait, IEditControllerTrait};
use vst3::Steinberg::{kNotImplemented, kResultOk, tresult, IBStream};

use super::com::Stream;
use super::Vst3Plugin;
use crate::host::{PluginError, PluginInstance};

const MAGIC: &[u8; 4] = b"QBP1";

fn read(call: impl FnOnce(*mut IBStream) -> tresult) -> Result<Vec<u8>, PluginError> {
    let stream = ComWrapper::new(Stream::default());
    let raw = stream.as_com_ref::<IBStream>().ok_or(PluginError::State)?;
    match call(raw.as_ptr()) {
        code if code == kResultOk || code == kNotImplemented => Ok(stream.bytes()),
        _ => Err(PluginError::Call("getState")),
    }
}

fn write(bytes: &[u8], call: impl FnOnce(*mut IBStream) -> tresult) -> Result<(), PluginError> {
    let stream = Stream::new(bytes);
    let raw = stream.as_com_ref::<IBStream>().ok_or(PluginError::State)?;
    match call(raw.as_ptr()) {
        code if code == kResultOk || code == kNotImplemented => Ok(()),
        _ => Err(PluginError::Call("setState")),
    }
}

pub(super) fn save(plugin: &Vst3Plugin) -> Result<Vec<u8>, PluginError> {
    // The component may not have heard of these yet. Read them first: a change
    // that arrives in between is then saved twice rather than not at all.
    let pending = plugin.params.pending();
    // SAFETY: both halves are alive and the stream outlives each call.
    let component = read(|s| unsafe { plugin.component.getState(s) })?;
    let controller = match plugin.controller.as_ref().filter(|_| plugin.separate) {
        // SAFETY: as above.
        Some(controller) => read(|s| unsafe { controller.getState(s) })?,
        None => Vec::new(),
    };
    let mut out = [MAGIC.as_slice(), &plugin.id].concat();
    for part in [&component, &controller] {
        out.extend((part.len() as u32).to_le_bytes());
        out.extend(part);
    }
    for (id, value) in pending {
        out.extend(id.to_le_bytes());
        out.extend(value.to_le_bytes());
    }
    Ok(out)
}

fn take<'a>(bytes: &mut &'a [u8], count: usize) -> Result<&'a [u8], PluginError> {
    let (head, rest) = bytes.split_at_checked(count).ok_or(PluginError::State)?;
    *bytes = rest;
    Ok(head)
}

fn number(bytes: &mut &[u8]) -> Result<u32, PluginError> {
    let raw = take(bytes, 4)?.try_into().map_err(|_| PluginError::State)?;
    Ok(u32::from_le_bytes(raw))
}

pub(super) fn restore(plugin: &mut Vst3Plugin, mut bytes: &[u8]) -> Result<(), PluginError> {
    let bytes = &mut bytes;
    if take(bytes, 4)? != MAGIC || take(bytes, 16)? != plugin.id {
        return Err(PluginError::State);
    }
    let size = number(bytes)? as usize;
    let component = take(bytes, size)?;
    let size = number(bytes)? as usize;
    let own = take(bytes, size)?;
    let mut pending = Vec::new();
    while !bytes.is_empty() {
        let id = number(bytes)?;
        let raw = take(bytes, 8)?.try_into().map_err(|_| PluginError::State)?;
        pending.push((id, f64::from_le_bytes(raw)));
    }
    // Older edits must not overwrite the restored settings.
    plugin.params.discard();
    // SAFETY: both halves are alive and the stream outlives each call.
    unsafe {
        write(component, |s| plugin.component.setState(s))?;
        if let Some(controller) = &plugin.controller {
            write(component, |s| controller.setComponentState(s))?;
            if plugin.separate {
                write(own, |s| controller.setState(s))?;
            }
        }
    }
    for (id, value) in pending {
        plugin.set_parameter(id, value)?;
    }
    Ok(())
}
