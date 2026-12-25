//! The plugins of a strip as the settings file holds them.

use std::collections::BTreeMap;
use std::fmt::Write;
use std::path::Path;

use quietbus_plugins::vst3::PluginClass;
use serde::{Deserialize, Deserializer, Serialize};
use serde_json::Value;

/// One plugin of a strip. Everything is plain text and is checked only when the
/// plugin is loaded, so a damaged entry can be shown, kept or removed.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize)]
pub struct SavedPlugin {
    /// The plugin's file.
    pub file: String,
    /// Which plugin in the file, as 32 hexadecimal digits.
    pub class: String,
    /// Name to show, also when the plugin is gone.
    pub name: String,
    /// Who made it, or empty.
    pub vendor: String,
    /// Version text, or empty.
    pub version: String,
    /// The user switched it off.
    pub bypass: bool,
    /// What the plugin saved, as hexadecimal digits. Empty for a new plugin.
    pub state: String,
}

impl SavedPlugin {
    /// An entry for a plugin that was just added. `None` when the path is not
    /// valid Unicode, because it could not be found again.
    #[must_use]
    pub fn new(file: &Path, class: &PluginClass) -> Option<Self> {
        Some(Self {
            file: file.to_str()?.into(),
            class: to_hex(&class.id),
            name: class.name.clone(),
            vendor: class.vendor.clone(),
            version: class.version.clone(),
            bypass: false,
            state: String::new(),
        })
    }

    /// A copy that holds this plugin state.
    #[must_use]
    pub fn with_state(self, state: &[u8]) -> Self {
        Self {
            state: to_hex(state),
            ..self
        }
    }

    /// What to ask the [`PluginLibrary`](crate::PluginLibrary) for.
    ///
    /// # Errors
    /// Says why the entry cannot be used.
    pub fn class(&self) -> Result<PluginClass, String> {
        let id = from_hex(&self.class).and_then(|id| id.try_into().ok());
        Ok(PluginClass {
            id: id.ok_or("The saved entry does not say which plugin it was.")?,
            name: self.name.clone(),
            vendor: self.vendor.clone(),
            version: self.version.clone(),
            is_effect: true,
        })
    }

    /// The saved plugin state, empty when there is none.
    ///
    /// # Errors
    /// Says why the entry cannot be used.
    pub fn state(&self) -> Result<Vec<u8>, String> {
        from_hex(&self.state).ok_or_else(|| "The saved plugin settings are damaged.".into())
    }

    /// `None` when nothing in it says which plugin it was. Any other damage
    /// leaves an empty field.
    fn read(entry: &Value) -> Option<Self> {
        let entry = entry.as_object()?;
        let text = |key| {
            let text = entry.get(key).and_then(Value::as_str);
            text.unwrap_or_default().to_owned()
        };
        Some(Self {
            file: text("file"),
            class: text("class"),
            name: text("name"),
            vendor: text("vendor"),
            version: text("version"),
            bypass: entry.get("bypass").and_then(Value::as_bool) == Some(true),
            state: text("state"),
        })
    }
}

fn read_entries(list: &Value) -> Vec<SavedPlugin> {
    let entries = list.as_array().into_iter().flatten();
    entries.filter_map(SavedPlugin::read).collect()
}

/// Reads a list. Damage in it never makes the rest of the file unreadable.
pub(crate) fn read_list<'de, D: Deserializer<'de>>(from: D) -> Result<Vec<SavedPlugin>, D::Error> {
    Value::deserialize(from).map(|list| read_entries(&list))
}

/// [`read_list`] for every app.
pub(crate) fn read_map<'de, D: Deserializer<'de>>(
    from: D,
) -> Result<BTreeMap<String, Vec<SavedPlugin>>, D::Error> {
    let map = Value::deserialize(from)?;
    let lists = map.as_object().into_iter().flatten();
    Ok(lists
        .map(|(app, list)| (app.clone(), read_entries(list)))
        .collect())
}

fn to_hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        // Writing to a string cannot fail.
        let _ = write!(text, "{byte:02x}");
    }
    text
}

fn from_hex(text: &str) -> Option<Vec<u8>> {
    let digit = |byte: u8| char::from(byte).to_digit(16);
    let pairs = text.as_bytes().chunks(2);
    pairs
        .map(|pair| match *pair {
            [high, low] => u8::try_from(digit(high)? * 16 + digit(low)?).ok(),
            _ => None,
        })
        .collect()
}
