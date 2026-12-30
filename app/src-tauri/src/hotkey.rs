use pith_core::config::Config;
use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager, State};
use tauri_plugin_global_shortcut::{GlobalShortcutExt, Shortcut, ShortcutState};

#[derive(Clone, Serialize)]
pub struct HotkeyStatus {
    active: Option<String>,
    default: String,
    issue: Option<String>,
}

pub type Hotkeys = Mutex<HotkeyStatus>;

fn parse(value: &str) -> Result<Shortcut, String> {
    let shortcut: Shortcut = value
        .parse()
        .map_err(|_| format!("Invalid shortcut {value}. Record a new combination."))?;
    if shortcut.mods.is_empty() {
        return Err("Include a modifier such as Control or Alt.".into());
    }
    Ok(shortcut)
}

// macOS can accept registration but route Space to an input source or Spotlight first.
#[cfg(target_os = "macos")]
fn reserved_space(shortcut: Shortcut, prefs: &plist::Value) -> bool {
    use tauri_plugin_global_shortcut::{Code, Modifiers};
    if shortcut.key != Code::Space {
        return false;
    }
    let Some(keys) = prefs
        .as_dictionary()
        .and_then(|p| p.get("AppleSymbolicHotKeys"))
        .and_then(plist::Value::as_dictionary)
    else {
        return false;
    };
    let mut flags = 0;
    for (modifier, mask) in [
        (Modifiers::SHIFT, 0x20000),
        (Modifiers::CONTROL, 0x40000),
        (Modifiers::ALT, 0x80000),
        (Modifiers::SUPER, 0x100000),
    ] {
        if shortcut.mods.contains(modifier) {
            flags |= mask;
        }
    }
    keys.values()
        .filter_map(plist::Value::as_dictionary)
        .any(|key| {
            if key.get("enabled").and_then(plist::Value::as_boolean) != Some(true) {
                return false;
            }
            let params = key
                .get("value")
                .and_then(plist::Value::as_dictionary)
                .and_then(|v| v.get("parameters"))
                .and_then(plist::Value::as_array);
            params.is_some_and(|p| {
                p.len() == 3
                    && p[1].as_unsigned_integer() == Some(49)
                    && p[2].as_unsigned_integer() == Some(flags)
            })
        })
}

#[cfg(target_os = "macos")]
fn emoji_space(shortcut: Shortcut) -> bool {
    use tauri_plugin_global_shortcut::{Code, Modifiers};
    shortcut.key == Code::Space
        && shortcut.mods.contains(Modifiers::CONTROL)
        && shortcut.mods.contains(Modifiers::SUPER)
}

fn register(app: &AppHandle, shortcut: Shortcut) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    if emoji_space(shortcut) {
        return Err("macOS uses Control-Command-Space for emoji. Choose another shortcut.".into());
    }
    #[cfg(target_os = "macos")]
    if shortcut.key == tauri_plugin_global_shortcut::Code::Space {
        let path = super::home_dir().join("Library/Preferences/com.apple.symbolichotkeys.plist");
        if plist::Value::from_file(path).is_ok_and(|prefs| reserved_space(shortcut, &prefs)) {
            return Err("macOS uses this shortcut. Choose another or change it in System Settings → Keyboard → Keyboard Shortcuts.".into());
        }
    }
    app.global_shortcut()
        .on_shortcut(shortcut, |app, _, event| {
            if event.state == ShortcutState::Pressed {
                super::show_capture(app);
            }
        })
        .map_err(|err| {
            format!("Could not register {shortcut}. Another app may be using it. ({err})")
        })
}

pub fn setup(app: &AppHandle) {
    let default = Config::default().capture_hotkey;
    let saved = Config::load_from(&Config::path())
        .map(|c| c.capture_hotkey)
        .unwrap_or_else(|_| default.clone());
    let mut status = HotkeyStatus {
        active: None,
        default: default.clone(),
        issue: None,
    };
    match parse(&saved).and_then(|s| register(app, s)) {
        Ok(()) => status.active = Some(saved),
        Err(err) => {
            let fallback =
                if saved != default && parse(&default).and_then(|s| register(app, s)).is_ok() {
                    status.active = Some(default.clone());
                    format!("Using {default} for now.")
                } else {
                    "Use Capture from the tray for now.".into()
                };
            status.issue = Some(format!("{saved} is unavailable. {err} {fallback}"));
        }
    }
    app.manage(Mutex::new(status));
}

#[tauri::command]
pub async fn hotkey_status(state: State<'_, Hotkeys>) -> Result<HotkeyStatus, String> {
    Ok(state.lock().map_err(|_| "Shortcut lock failed")?.clone())
}

// Keep the old shortcut registered until the OS accepts the new one.
fn switch(
    old: Option<Shortcut>,
    next: Shortcut,
    add: impl Fn(Shortcut) -> Result<(), String>,
    remove: impl Fn(Shortcut) -> Result<(), String>,
    save: impl FnOnce() -> Result<(), String>,
) -> Result<(), String> {
    if old == Some(next) {
        return save();
    }
    add(next)?;
    if let Some(previous) = old {
        if let Err(err) = remove(previous) {
            remove(next)?;
            return Err(err);
        }
    }
    if let Err(err) = save() {
        remove(next)?;
        if let Some(previous) = old {
            add(previous)?;
        }
        return Err(err);
    }
    Ok(())
}

pub fn save(app: &AppHandle, config: Config, retry: bool) -> Result<(), String> {
    let state = app.state::<Hotkeys>();
    let mut status = state.lock().map_err(|_| "Shortcut lock failed")?;
    let path = Config::path();
    let persist = || config.save_to(&path).map_err(|e| e.to_string());
    if !retry && Config::load_from(&path).is_ok_and(|c| c.capture_hotkey == config.capture_hotkey) {
        return persist();
    }
    let next = parse(&config.capture_hotkey)?;
    let old = status.active.as_deref().map(parse).transpose()?;
    switch(
        old,
        next,
        |key| register(app, key),
        |key| {
            app.global_shortcut()
                .unregister(key)
                .map_err(|e| e.to_string())
        },
        persist,
    )?;
    status.active = Some(config.capture_hotkey);
    status.issue = None;
    let _ = app.emit("hotkey-error", "");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    #[test]
    fn mac_aliases_and_combinations() {
        assert_eq!(parse("cmd+Option+Alt+Space"), parse("Alt+Super+Space"));
        assert_eq!(
            parse("Ctrl+Option+Cmd+Space"),
            parse("Ctrl+Alt+Super+Space")
        );
        assert!(parse("Space").is_err());
    }

    #[test]
    fn failed_switch_preserves_previous_binding() {
        let old = parse("Ctrl+Alt+Super+N").unwrap();
        let next = parse("Ctrl+Alt+Q").unwrap();
        let active = RefCell::new(vec![old]);
        for conflict in [true, false] {
            let result = switch(
                Some(old),
                next,
                |key| {
                    if conflict {
                        return Err("taken".into());
                    }
                    active.borrow_mut().push(key);
                    Ok(())
                },
                |key| {
                    active.borrow_mut().retain(|k| *k != key);
                    Ok(())
                },
                || {
                    assert!(!conflict);
                    Err("disk full".into())
                },
            );
            assert!(result.is_err());
            assert_eq!(*active.borrow(), vec![old]);
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn checks_only_enabled_system_shortcuts() {
        let prefs = plist::Value::from_reader_xml(
            br#"<plist version="1.0"><dict><key>AppleSymbolicHotKeys</key><dict>
          <key>61</key><dict><key>enabled</key><true/><key>value</key><dict><key>parameters</key>
          <array><integer>32</integer><integer>49</integer><integer>786432</integer></array>
          </dict></dict></dict></dict></plist>"#
                .as_slice(),
        )
        .unwrap();
        assert!(reserved_space(parse("Ctrl+Option+Space").unwrap(), &prefs));
        assert!(!reserved_space(
            parse("Ctrl+Option+Cmd+Space").unwrap(),
            &prefs
        ));
        assert!(emoji_space(parse("Ctrl+Alt+Super+Space").unwrap()));
        assert!(emoji_space(parse("Ctrl+Super+Space").unwrap()));
        assert!(!emoji_space(parse("Ctrl+Alt+Super+N").unwrap()));
    }
}
