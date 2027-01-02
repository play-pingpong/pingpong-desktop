//! The values of secret variables, in the keychain of the Mac. The files have only their names.

use std::collections::BTreeMap;
use std::path::Path;

use gpui_kit::{App, Task};

/// By the name of the variable
pub type Secrets = BTreeMap<String, String>;

/// The keychain has one entry for each environment, so macOS has to ask at most once for it
fn entry(file: &Path) -> String {
    format!("PingPong {}", file.display())
}

pub fn read(file: &Path, cx: &App) -> Task<Result<Secrets, String>> {
    let found = keychain::read(&entry(file), cx);
    cx.background_executor().spawn(async move {
        let failed = |error: String| format!("The secret values can't be read. {error}");
        match found.await.map_err(failed)? {
            Some(text) => serde_json::from_slice(&text).map_err(|error| failed(error.to_string())),
            None => Ok(Secrets::new()),
        }
    })
}

/// Replaces all values of an environment
pub fn write(file: &Path, secrets: &Secrets, cx: &App) -> Task<Result<(), String>> {
    let (entry, secrets) = (entry(file), secrets.clone());
    cx.spawn(async move |cx| {
        let work = if secrets.is_empty() {
            // Deleting what isn't there would be an error
            match cx.update(|cx| keychain::read(&entry, cx)).await {
                Ok(None) => return Ok(()),
                _ => cx.update(|cx| keychain::delete(&entry, cx)),
            }
        } else {
            let text = serde_json::to_vec(&secrets).map_err(|error| error.to_string())?;
            cx.update(|cx| keychain::write(&entry, &text, cx))
        };
        work.await
            .map_err(|error| format!("The secret values can't be saved. {error}"))
    })
}

/// Gives the values to the same environment at another place, and keeps the old ones only while its file is still there.
/// Values that it has there already stay, unless they are left from one that is gone.
pub fn copy(from: &Path, to: &Path, is_new: bool, cx: &App) -> Task<Result<(), String>> {
    let values = read(from, cx);
    let there = match is_new {
        true => Task::ready(Ok(Secrets::new())),
        false => read(to, cx),
    };
    let (from, to) = (from.to_path_buf(), to.to_path_buf());
    cx.spawn(async move |cx| {
        let mut values = values.await?;
        values.extend(there.await?);
        cx.update(|cx| write(&to, &values, cx)).await?;
        if from.exists() {
            return Ok(());
        }
        cx.update(|cx| write(&from, &Secrets::new(), cx)).await
    })
}

#[cfg(not(test))]
mod keychain {
    use super::*;

    type Result<T> = std::result::Result<T, String>;

    pub fn read(entry: &str, cx: &App) -> Task<Result<Option<Vec<u8>>>> {
        let found = cx.read_credentials(entry);
        cx.background_executor().spawn(async move {
            let found = found.await.map_err(|error| error.to_string())?;
            Ok(found.map(|(_, text)| text))
        })
    }

    pub fn write(entry: &str, text: &[u8], cx: &App) -> Task<Result<()>> {
        let written = cx.write_credentials(entry, "PingPong", text);
        cx.background_executor()
            .spawn(async move { written.await.map_err(|error| error.to_string()) })
    }

    pub fn delete(entry: &str, cx: &App) -> Task<Result<()>> {
        let deleted = cx.delete_credentials(entry);
        cx.background_executor()
            .spawn(async move { deleted.await.map_err(|error| error.to_string()) })
    }
}

/// Tests never touch the real one
#[cfg(test)]
mod keychain {
    use super::*;
    use std::sync::Mutex;

    static ENTRIES: Mutex<BTreeMap<String, Vec<u8>>> = Mutex::new(BTreeMap::new());

    pub fn read(entry: &str, _: &App) -> Task<Result<Option<Vec<u8>>, String>> {
        Task::ready(Ok(ENTRIES.lock().unwrap().get(entry).cloned()))
    }

    pub fn write(entry: &str, text: &[u8], _: &App) -> Task<Result<(), String>> {
        ENTRIES.lock().unwrap().insert(entry.into(), text.into());
        Task::ready(Ok(()))
    }

    pub fn delete(entry: &str, _: &App) -> Task<Result<(), String>> {
        let deleted = ENTRIES.lock().unwrap().remove(entry);
        Task::ready(deleted.map(|_| ()).ok_or("It isn't there".into()))
    }
}
