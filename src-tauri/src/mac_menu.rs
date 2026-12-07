//! macOS menu bar: the app menu, Edit, Map, View, Window and Help, in the app's language.
//!
//! The webview sends the labels (`set_app_menu`, again whenever the language changes), so the
//! texts live in one place (src/lib/i18n.ts). Items with an id from the shortcuts table
//! (src/lib/shortcuts.ts) are sent back as a `menu-action` event and run there; their ⌘ keys
//! belong to the menu from then on (the webview no longer sees them as key presses).
use std::collections::HashMap;

use tauri::menu::{AboutMetadata, Menu, MenuItem, PredefinedMenuItem, Submenu};
use tauri::{AppHandle, Emitter, Runtime};

/// Prefix of the ids of items that run a shortcut in the webview.
const ACTION: &str = "action:";

/// `(shortcut id, accelerator)` of each Map / View / Help item; `None` in place of an item is a
/// separator. Plain-letter shortcuts (L, M, …) get no accelerator: a menu key would also fire
/// while the user types in a text field.
const MAP_ITEMS: &[Option<(&str, Option<&str>)>] = &[
    Some(("search", Some("CmdOrCtrl+F"))),
    Some(("palette", Some("CmdOrCtrl+K"))),
    Some(("newRoute", Some("CmdOrCtrl+R"))),
    None,
    Some(("locate", None)),
    Some(("nearby", None)),
    Some(("categories", None)),
    Some(("measure", None)),
    None,
    Some(("historyMac", Some("CmdOrCtrl+Y"))),
    Some(("favorites", Some("CmdOrCtrl+B"))),
    Some(("data", Some("CmdOrCtrl+Shift+D"))),
    None,
    Some(("print", Some("CmdOrCtrl+P"))),
];
const VIEW_ITEMS: &[Option<(&str, Option<&str>)>] = &[Some(("layers", None)), Some(("3d", None)), Some(("north", None))];

fn refs<R: Runtime>(v: &[Box<dyn tauri::menu::IsMenuItem<R>>]) -> Vec<&dyn tauri::menu::IsMenuItem<R>> {
    v.iter().map(|b| b.as_ref()).collect()
}

pub fn set<R: Runtime>(app: &AppHandle<R>, labels: &HashMap<String, String>) -> tauri::Result<()> {
    let l = |k: &str| labels.get(k).cloned().unwrap_or_else(|| k.to_string());
    let action = |id: &str, accel: Option<&str>| MenuItem::with_id(app, format!("{ACTION}{id}"), l(id), true, accel);
    let items = |list: &[Option<(&str, Option<&str>)>]| -> tauri::Result<Vec<Box<dyn tauri::menu::IsMenuItem<R>>>> {
        list.iter()
            .map(|it| -> tauri::Result<Box<dyn tauri::menu::IsMenuItem<R>>> {
                Ok(match it {
                    Some((id, accel)) => Box::new(action(id, *accel)?),
                    None => Box::new(PredefinedMenuItem::separator(app)?),
                })
            })
            .collect()
    };

    let pkg = app.package_info();
    let about = AboutMetadata { name: Some(l("appName")), version: Some(pkg.version.to_string()), copyright: Some("© OpenStreetMap contributors · Protomaps".into()), ..Default::default() };
    let app_menu = Submenu::with_items(
        app,
        l("appName"),
        true,
        &[
            &PredefinedMenuItem::about(app, Some(&l("about")), Some(about))?,
            &PredefinedMenuItem::separator(app)?,
            &MenuItem::with_id(app, format!("{ACTION}settings"), l("settings"), true, Some("CmdOrCtrl+Comma"))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::services(app, Some(&l("services")))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::hide(app, Some(&l("hide")))?,
            &PredefinedMenuItem::hide_others(app, Some(&l("hideOthers")))?,
            &PredefinedMenuItem::show_all(app, Some(&l("showAll")))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::quit(app, Some(&l("quit")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        l("edit"),
        true,
        &[
            &PredefinedMenuItem::undo(app, Some(&l("undo")))?,
            &PredefinedMenuItem::redo(app, Some(&l("redo")))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::cut(app, Some(&l("cut")))?,
            &PredefinedMenuItem::copy(app, Some(&l("copy")))?,
            &PredefinedMenuItem::paste(app, Some(&l("paste")))?,
            &PredefinedMenuItem::select_all(app, Some(&l("selectAll")))?,
        ],
    )?;
    let map_items = items(MAP_ITEMS)?;
    let map = Submenu::with_items(app, l("map"), true, &refs(&map_items))?;
    let mut view_items = items(VIEW_ITEMS)?;
    view_items.push(Box::new(PredefinedMenuItem::separator(app)?));
    view_items.push(Box::new(PredefinedMenuItem::fullscreen(app, Some(&l("fullscreen")))?));
    let view = Submenu::with_items(app, l("view"), true, &refs(&view_items))?;
    let window = Submenu::with_items(
        app,
        l("window"),
        true,
        &[
            &PredefinedMenuItem::minimize(app, Some(&l("minimize")))?,
            &PredefinedMenuItem::maximize(app, Some(&l("zoom")))?,
            &PredefinedMenuItem::separator(app)?,
            &PredefinedMenuItem::close_window(app, Some(&l("closeWindow")))?,
        ],
    )?;
    let help = Submenu::with_items(app, l("helpMenu"), true, &[&action("help", None)?])?;
    let menu = Menu::with_items(app, &[&app_menu, &edit, &map, &view, &window, &help])?;
    app.set_menu(menu)?;
    // macOS adds its own entries to these two (window list, help search)
    let _ = window.set_as_windows_menu_for_nsapp();
    let _ = help.set_as_help_menu_for_nsapp();
    Ok(())
}

/// Route the menu's own items to the webview (registered once at start).
pub fn install_handler<R: Runtime>(app: &AppHandle<R>) {
    app.on_menu_event(|app, ev| {
        if let Some(id) = ev.id().as_ref().strip_prefix(ACTION) {
            let _ = app.emit("menu-action", id.to_string());
        }
    });
}
