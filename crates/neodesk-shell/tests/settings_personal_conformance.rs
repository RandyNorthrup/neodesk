#![allow(clippy::panic, clippy::unwrap_used, clippy::float_cmp)] // test helpers; exact equality is the point

//! Settings' personal pages compute exactly what the Python reference did, case by case
//! (`tests/conformance/settings_personal_cases.json`, made by `tests/conformance/make_settings_personal_cases.py`):
//! mimeapps.list edits and the terminal list; Appearance's saves, text size, cursor and themed programs; the Dock's
//! pin descriptions, validation, wake key and sliders; Installed apps' list, Uninstall and the override files Modify
//! writes; Search & privacy's folders and browsers; the wallpaper helpers; About's facts. Every save is checked
//! against the config file the reference wrote, byte for byte.

use std::cell::RefCell;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use neodesk_core::compositor::hyprland::Hyprland;
use neodesk_core::compositor::hyprland_settings::{Bind, Store};
use neodesk_core::compositor::{Backend, CompositorError};
use neodesk_core::config::Value as ConfigValue;
use neodesk_core::desktop_entries::App;
use neodesk_core::paths::XdgDirs;
use neodesk_shell::packages::{PackageInfo, Source, UninstallError};
use neodesk_shell::settings::context::{Desktop, Outbox};
use neodesk_shell::settings::controls::{Control, PageSpec, Res, SettingError};
use neodesk_shell::settings::interface::{Interface, SCHEMA};
use neodesk_shell::settings::personal::backends::about;
use neodesk_shell::settings::personal::backends::app_overrides::{self, Overrides, Property};
use neodesk_shell::settings::personal::backends::default_apps::{self as da, Choices};
use neodesk_shell::settings::personal::pages::appearance::Appearance;
use neodesk_shell::settings::personal::pages::dock::DockPage;
use neodesk_shell::settings::personal::pages::installed_apps::{self, InstalledAppsPage};
use neodesk_shell::settings::personal::pages::privacy::Privacy;
use neodesk_shell::settings::personal::pages::wallpaper::{self as wp, Wallpaper};
use serde_json::{Value, json};

const PNG: &[u8] = b"\x89PNG\r\n\x1a\n0000000000000000";

fn cases() -> Value {
    let file = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/conformance/settings_personal_cases.json");
    let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    serde_json::from_str(&text).unwrap_or_else(|e| panic!("{}: {e}", file.display()))
}

fn text(value: &Value) -> &str {
    value.as_str().unwrap_or_else(|| panic!("not a string: {value}"))
}

fn strings(value: &Value) -> Vec<String> {
    value.as_array().unwrap().iter().map(|v| text(v).to_owned()).collect()
}

fn list(value: &Value) -> &Vec<Value> {
    value.as_array().unwrap_or_else(|| panic!("not a list: {value}"))
}

/// A fresh home: its folder (kept while the value lives) and a desktop on it, as the maker's `home()`.
struct Home {
    dir: tempfile::TempDir,
    desktop: Rc<Desktop>,
}

impl Home {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let environ: HashMap<String, String> = [
            ("HOME".to_owned(), dir.path().display().to_string()),
            ("XDG_RUNTIME_DIR".to_owned(), dir.path().join("run").display().to_string()),
        ]
        .into_iter()
        .collect();
        let dirs = neodesk_core::paths::resolve_from(&environ).unwrap();
        let (effects, _received) = futures_channel::mpsc::unbounded();
        Self { dir, desktop: Desktop::new(dirs, Outbox::new(effects)) }
    }

    fn root(&self) -> &Path {
        self.dir.path()
    }

    fn dirs(&self) -> &XdgDirs {
        &self.desktop.dirs
    }

    fn plain(&self, message: &str) -> String {
        message.replace(&self.root().display().to_string(), "<home>")
    }

    fn outcome(&self, result: Res<()>) -> Value {
        result.err().map_or(Value::Null, |err| json!(self.plain(&err.0)))
    }

    fn config(&self) -> String {
        std::fs::read_to_string(self.dirs().config_file()).unwrap_or_default()
    }

    /// NeoDesk's Hyprland settings with Hyprland faked (an existing hyprland.lua), and how often it reloaded.
    fn hypr(&self, binds: Vec<Bind>) -> (Rc<RefCell<Store>>, Arc<AtomicUsize>) {
        let lua = self.dirs().config_home.join("hypr/hyprland.lua");
        std::fs::create_dir_all(lua.parent().unwrap()).unwrap();
        std::fs::write(&lua, "-- mine\n").unwrap();
        let reloads = Arc::new(AtomicUsize::new(0));
        let counting = Arc::clone(&reloads);
        let mut store = Store::new(
            self.dirs().clone(),
            Box::new(|_| Ok(())),
            Box::new(move || {
                counting.fetch_add(1, Ordering::SeqCst);
                Ok(())
            }),
        );
        store.settings.binds = binds;
        (Rc::new(RefCell::new(store)), reloads)
    }
}

fn control(spec: &PageSpec, label: &str) -> Control {
    (spec.basic)()
        .into_iter()
        .chain((spec.advanced)())
        .flat_map(|s| s.controls)
        .find(|c| c.label() == label)
        .unwrap_or_else(|| panic!("no control {label}"))
}

fn choice_options(spec: &PageSpec, label: &str) -> Value {
    let Control::Choice(choice) = control(spec, label) else { panic!("{label} is not a menu") };
    json!((choice.options)().unwrap().into_iter().map(|(v, l)| vec![v, l]).collect::<Vec<_>>())
}

fn set_choice(spec: &PageSpec, label: &str, value: &str) {
    match control(spec, label) {
        Control::Choice(c) => (c.set)(value.to_owned()).unwrap(),
        Control::Text(c) => (c.set)(value.to_owned()).unwrap(),
        _ => panic!("{label} takes no text"),
    }
}

#[test]
fn mimeapps_lists_change_only_the_chosen_lines() {
    for case in list(&cases()["with_defaults"]) {
        let choices: Choices = list(&case["choices"])
            .iter()
            .map(|pair| (text(&pair[0]).to_owned(), pair[1].as_str().map(str::to_owned)))
            .collect();
        assert_eq!(da::with_defaults(text(&case["text"]), &choices), text(&case["result"]), "{case}");
    }
}

#[test]
fn the_terminal_list_is_read_and_rewritten() {
    for case in list(&cases()["terminals"]) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("xdg-terminals.list");
        if let Some(listed) = case["text"].as_str() {
            std::fs::write(&path, listed).unwrap();
        }
        assert_eq!(da::DefaultApps::new(dir.path()).terminal(), text(&case["terminal"]), "{case}");
        let current = da::read_text(&path).unwrap().unwrap_or_default();
        assert_eq!(da::with_terminal(&current, "kitty.desktop"), text(&case["rewritten"]), "{case}");
    }
}

#[test]
fn bytes_that_are_not_text_are_reported_as_python_reports_them() {
    for case in list(&cases()["decode"]) {
        let bytes: Vec<u8> = list(&case["bytes"]).iter().map(|b| u8::try_from(b.as_u64().unwrap()).unwrap()).collect();
        let err = std::str::from_utf8(&bytes).unwrap_err();
        assert_eq!(da::decode_error(&bytes, err), text(&case["message"]), "{case}");
    }
}

type Seen = Rc<RefCell<Vec<Value>>>;

fn appearance_step(page: &Appearance, interface: &Interface, name: &str, value: &Value) -> Res<()> {
    match name {
        "theme" => page.set_theme(text(value)),
        "animations" => page.set_animations(text(value)),
        "look" => page.set_look(text(&value[0]), value[1].as_f64().unwrap()),
        "text_scale" => page.set_text_scale(text(value)),
        "scale_factor" => interface.set_number("text-scaling-factor", value.as_f64().unwrap()),
        "font" => page.set_font(text(value)),
        "cursor_size" => page.set_cursor_size(text(value)),
        "cursor_theme" => page.set_cursor(Some(text(value)), None),
        "icon_theme" => page.set_icon_theme(text(value)),
        "themed" => page.set_themed(strings(value)),
        "add_themed" => page.add_themed(text(value)),
        _ => panic!("no step {name}"),
    }
}

#[test]
fn appearance_saves_what_the_reference_saved() {
    for case in list(&cases()["appearance"]) {
        let home = Home::new();
        let icons = home.dirs().data_home.join("icons");
        std::fs::create_dir_all(icons.join("Pointer/cursors")).unwrap();
        std::fs::create_dir_all(icons.join("Fancy")).unwrap();
        std::fs::write(icons.join("Fancy/index.theme"), "[Icon Theme]\nDirectories=48x48/apps\n").unwrap();
        let (store, _) = home.hypr(Vec::new());
        let (restyled, applied): (Seen, Seen) = (Rc::default(), Rc::default());
        let (r, a) = (Rc::clone(&restyled), Rc::clone(&applied));
        let interface = Rc::new(Interface::in_memory(SCHEMA));
        let page = Appearance::new(
            &home.desktop,
            Rc::clone(&interface),
            &store,
            Rc::new(move |theme, look| {
                r.borrow_mut().push(json!([theme.key, look.glass_opacity, look.glass_blur, look.corner_radius]));
            }),
            Rc::new(move |theme, previous| a.borrow_mut().push(json!([theme.key, previous.key]))),
        );
        let errors: Vec<Value> = list(&case["steps"])
            .iter()
            .map(|step| home.outcome(appearance_step(&page, &interface, text(&step[0]), &step[1])))
            .collect();
        assert_eq!(json!(errors), case["errors"], "{}", case["steps"]);
        assert_eq!(home.config(), text(&case["config"]), "{}", case["steps"]);
        assert_eq!(json!(*restyled.borrow()), case["restyled"], "{}", case["steps"]);
        assert_eq!(json!(*applied.borrow()), case["applied"], "{}", case["steps"]);
        assert_eq!(page.text_scale().unwrap(), text(&case["text_scale"]), "{}", case["steps"]);
        assert_eq!(interface.get("font-name").unwrap(), text(&case["font"]));
        assert_eq!(json!(interface.get_bool("enable-animations").unwrap()), case["animations"]);
        let cursor = json!([interface.get("cursor-theme").unwrap(), interface.get_int("cursor-size").unwrap()]);
        assert_eq!(cursor, case["cursor"], "{}", case["steps"]);
        assert_eq!(interface.get("icon-theme").unwrap(), text(&case["icon_theme"]));
        assert_eq!(json!(store.borrow().settings.env), case["env"], "{}", case["steps"]);
        assert_eq!(
            page.add_back_options().map(|o| json!(o.into_iter().map(|(v, l)| vec![v, l]).collect::<Vec<_>>())),
            Ok(case["add_back"].clone())
        );
    }
}

fn dock_app(id: &str, name: &str, categories: &[&str]) -> App {
    App {
        id: id.to_owned(),
        name: name.to_owned(),
        generic: String::new(),
        description: String::new(),
        keywords: Vec::new(),
        executable: id.trim_end_matches(".desktop").to_owned(),
        categories: categories.iter().map(|c| (*c).to_owned()).collect(),
        filename: format!("/{id}"),
        icon: None,
    }
}

fn dock_apps() -> Vec<App> {
    let mut apps = vec![
        dock_app("kitty.desktop", "kitty", &["System", "TerminalEmulator"]),
        dock_app("foot.desktop", "Foot", &["TerminalEmulator"]),
        dock_app("calculator.desktop", "Calculator", &[]),
        dock_app("gimp.desktop", "GIMP", &[]),
    ];
    apps.extend((0..14).map(|i| dock_app(&format!("a{i}.desktop"), &format!("App {i}"), &[])));
    apps
}

fn offline() -> Rc<dyn Backend> {
    Rc::new(Hyprland::new(Box::new(|_| Err(CompositorError("not running".to_owned())))))
}

const DESCRIBED: [&str; 7] =
    ["kitty.desktop", "gone.desktop", "@terminal", "@made-up", "@text-editor-x", "calculator.desktop", ""];

fn pin_lists() -> Vec<Vec<String>> {
    let ids: Vec<String> = dock_apps().into_iter().map(|a| a.id).collect();
    vec![
        Vec::new(),
        vec!["kitty.desktop".into(), "@terminal".into()],
        vec!["calculator.desktop".into(), "@terminal".into(), "foot.desktop".into()],
        ids[..16].to_vec(),
        ids[..17].to_vec(),
        vec!["gone.desktop".into(), "@made-up".into()],
    ]
}

#[test]
fn dock_pins_are_described_and_offered_as_the_reference_did() {
    for case in list(&cases()["dock"]) {
        let home = Home::new();
        if let Some(listed) = case["terminals"].as_str() {
            std::fs::create_dir_all(&home.dirs().config_home).unwrap();
            std::fs::write(home.dirs().config_home.join("xdg-terminals.list"), listed).unwrap();
        }
        let (store, _) = home.hypr(Vec::new());
        let page = DockPage::new(&home.desktop, &store, offline(), Rc::new(dock_apps));
        let described: Vec<String> = DESCRIBED.iter().map(|e| page.describe(e)).collect();
        assert_eq!(json!(described), case["described"], "{}", case["terminals"]);
        let choices: Vec<Vec<String>> = pin_lists()
            .into_iter()
            .map(|pinned| {
                home.desktop.set_config("dock", "pinned", &ConfigValue::List(pinned)).unwrap();
                page.pin_choices().unwrap().into_iter().map(|(v, _)| v).collect()
            })
            .collect();
        assert_eq!(json!(choices), case["choices"], "{}", case["terminals"]);
    }
}

#[test]
fn dock_saves_what_the_reference_saved() {
    let wake = |command: &str, release: bool| Bind { keys: "SUPER + SUPER_L".into(), command: command.into(), release };
    let other = Bind { keys: "SUPER + B".into(), command: "firefox".into(), release: false };
    for case in list(&cases()["dock_steps"]) {
        let home = Home::new();
        let (store, reloads) = home.hypr(vec![other.clone(), wake("neodesk dock wake", true)]);
        let page = DockPage::new(&home.desktop, &store, offline(), Rc::new(dock_apps));
        let desktop = &home.desktop;
        let errors: Vec<Value> = list(&case["steps"])
            .iter()
            .map(|step| {
                let (name, value) = (text(&step[0]), &step[1]);
                #[allow(clippy::cast_possible_truncation)] // Python's int(): toward zero
                let whole = |v: &Value| ConfigValue::Int(v.as_f64().unwrap().trunc() as i64);
                home.outcome(match name {
                    "pins" => page.set_pins(strings(value)),
                    "add_pin" => page.add_pin(text(value)),
                    "wake_key" => page.set_wake_key(text(value)),
                    "wake_distance" | "orb_size" | "tile_size" => desktop.set_config("dock", name, &whole(value)),
                    "arc_spacing" | "magnification" | "animation_speed" => {
                        desktop.set_config("dock", name, &ConfigValue::Float(value.as_f64().unwrap()))
                    }
                    "magnify" | "wake_on_approach" => {
                        desktop.set_config("dock", name, &ConfigValue::Bool(value.as_bool().unwrap()))
                    }
                    "monitor" => desktop.set_config("dock", name, &ConfigValue::Str(text(value).to_owned())),
                    _ => panic!("no step {name}"),
                })
            })
            .collect();
        assert_eq!(json!(errors), case["errors"], "{}", case["steps"]);
        assert_eq!(home.config(), text(&case["config"]), "{}", case["steps"]);
        let binds: Vec<Value> =
            store.borrow().settings.binds.iter().map(|b| json!([b.keys, b.command, b.release])).collect();
        assert_eq!(json!(binds), case["binds"], "{}", case["steps"]);
        assert_eq!(json!(reloads.load(Ordering::SeqCst)), case["reloads"], "{}", case["steps"]);
    }
}

const ENTRY: &str = "[Desktop Entry]\nType=Application\nName=Viewer\nName[de]=Betrachter\nGenericName=Image viewer\nComment=Look at pictures\nComment[fr]=Regarder\n# the icon\nIcon=viewer\nIcon[de]=betrachter\nKeywords=photo;\nKeywords[de]=Foto;\nExec=viewer %f\nPath=/srv\nCategories=Graphics;\n\n[Desktop Action new]\nName=New window\nExec=viewer --new\n";

fn listed() -> Vec<App> {
    let app = |id: &str, name: &str, filename: &str, keywords: &[&str], executable: &str| App {
        id: id.to_owned(),
        name: name.to_owned(),
        generic: String::new(),
        description: String::new(),
        keywords: keywords.iter().map(|k| (*k).to_owned()).collect(),
        executable: executable.to_owned(),
        categories: Vec::new(),
        filename: filename.to_owned(),
        icon: None,
    };
    vec![
        app("viewer.desktop", "Viewer", "/v", &[], "viewer"),
        app("tool.desktop", "tool", "/t", &["hammer", "Fix"], "x"),
        app("big.desktop", "Big Game", "/b", &[], "big"),
        app("aur.desktop", "Áur Thing", "/a", &[], "aur"),
        app("loose.desktop", "loose script", "/l", &[], "loose"),
        app("wine-Programs-Notepad++.desktop", "Notepad++", "/w", &[], "wine-Programs-Notepad++"),
        app("zero.desktop", "Zero", "/z", &[], "zero"),
        app("half.desktop", "Half", "/h", &[], "half"),
    ]
}

fn infos() -> HashMap<String, PackageInfo> {
    let info = |source, package: Option<&str>, size, system| PackageInfo {
        source,
        package: package.map(str::to_owned),
        size_bytes: Some(size),
        system,
    };
    [
        ("/v", info(Source::Repository, Some("viewer"), 2_000_000, false)),
        ("/t", info(Source::Repository, Some("coreutils"), 1_000, true)),
        ("/b", info(Source::Flatpak, Some("com.big.Game"), 900_000_000, false)),
        ("/a", info(Source::Foreign, Some("aur-thing"), 2_500_000, false)),
        ("/z", info(Source::Repository, Some("zero"), 0, false)),
        ("/h", info(Source::Foreign, None, 1_500_000, false)),
    ]
    .into_iter()
    .map(|(path, info)| (path.to_owned(), info))
    .collect()
}

const QUERIES: [&str; 9] = ["", "photo", "VIEW", "hammer fix", "á", "game big", "nothing", "  ", "++"];

#[test]
fn installed_apps_list_and_remove_as_the_reference_did() {
    let cases = cases();
    let case = &cases["installed"];
    let home = Home::new();
    let system = home.root().join("system");
    std::fs::create_dir_all(system.join("applications")).unwrap();
    std::fs::write(system.join("applications/viewer.desktop"), ENTRY).unwrap();
    let overrides = Overrides::new(home.dirs(), Some(vec![system.clone()]));
    let hidden = app_overrides::with_value(&overrides.read("viewer.desktop").unwrap(), "hidden", Property::Flag(true));
    overrides.write("viewer.desktop", &hidden.unwrap()).unwrap();
    let removed: Rc<RefCell<Vec<String>>> = Rc::default();
    let removing = Rc::clone(&removed);
    let page = InstalledAppsPage::new(
        Overrides::new(home.dirs(), Some(vec![system])),
        Rc::new(listed),
        Rc::new(|_files: &[String]| Ok(infos())),
        Rc::new(move |info: &PackageInfo| {
            let package = info.package.clone().unwrap_or_else(|| "None".to_owned());
            if package == "com.big.Game" {
                return Err(UninstallError("com.big.Game was not removed: busy".to_owned()));
            }
            removing.borrow_mut().push(package);
            Ok(())
        }),
    );
    let spec = page.spec();
    let mut lists = list(&case["lists"]).iter();
    for query in QUERIES {
        for (sort, _) in installed_apps::SORTS {
            for (shown, _) in installed_apps::FILTERS {
                set_choice(&spec, "Search apps", query);
                set_choice(&spec, "Sort by", sort);
                set_choice(&spec, "Show", shown);
                let rows: Vec<Value> = page
                    .rows()
                    .unwrap()
                    .into_iter()
                    .map(|r| {
                        json!([
                            r.title,
                            r.detail,
                            r.app_icon,
                            r.actions.iter().map(|a| a.label.clone()).collect::<Vec<_>>()
                        ])
                    })
                    .collect();
                let expected = lists.next().unwrap();
                assert_eq!(
                    (query, sort, shown),
                    (text(&expected["query"]), text(&expected["sort"]), text(&expected["filter"]))
                );
                assert_eq!(json!(rows), expected["rows"], "{query:?} {sort} {shown}");
            }
        }
    }
    set_choice(&spec, "Search apps", "");
    set_choice(&spec, "Sort by", "name");
    set_choice(&spec, "Show", "all");
    for expected in list(&case["removals"]) {
        let found = match page.remove(text(&expected["app"])) {
            Ok(message) => json!({"app": expected["app"], "message": message, "error": null}),
            Err(SettingError(err)) => json!({"app": expected["app"], "message": null, "error": err}),
        };
        assert_eq!(&found, expected);
    }
    assert_eq!(json!(*removed.borrow()), case["removed"]);
    for expected in list(&case["sizes"]) {
        let info = PackageInfo {
            source: Source::Repository,
            package: Some("p".to_owned()),
            size_bytes: expected["size"].as_u64(),
            system: false,
        };
        assert_eq!(installed_apps::size_text(&info), text(&expected["text"]), "{expected}");
    }
}

fn property(value: &Value) -> Property {
    match value {
        Value::Bool(flag) => Property::Flag(*flag),
        Value::Array(_) => Property::List(strings(value)),
        _ => Property::Text(text(value).to_owned()),
    }
}

#[test]
fn modify_writes_the_override_files_the_reference_wrote() {
    for case in list(&cases()["overrides"]) {
        let home = Home::new();
        let system = home.root().join("system");
        std::fs::create_dir_all(system.join("applications")).unwrap();
        std::fs::write(system.join("applications/viewer.desktop"), ENTRY).unwrap();
        let store = Overrides::new(home.dirs(), Some(vec![system]));
        let auto = home.dirs().config_home.join("autostart/viewer.desktop");
        let errors: Vec<Value> = list(&case["steps"])
            .iter()
            .map(|step| {
                let (name, value) = (text(&step[0]), &step[1]);
                let done = if name == "reset" {
                    store.reset("viewer.desktop")
                } else if value == "mine" {
                    std::fs::create_dir_all(auto.parent().unwrap()).unwrap();
                    std::fs::write(&auto, "[Desktop Entry]\nName=mine\n").unwrap();
                    Ok(())
                } else {
                    store.read("viewer.desktop").and_then(|props| {
                        store.write("viewer.desktop", &app_overrides::with_value(&props, name, property(value))?)
                    })
                };
                home.outcome(done.map_err(|err| SettingError(err.0)))
            })
            .collect();
        assert_eq!(json!(errors), case["errors"], "{}", case["steps"]);
        let read = |path: PathBuf| std::fs::read_to_string(path).ok();
        let written = read(home.dirs().data_home.join("applications/viewer.desktop"));
        assert_eq!(json!(written), case["override"], "{}", case["steps"]);
        assert_eq!(json!(read(auto)), case["autostart"], "{}", case["steps"]);
        assert_eq!(json!(store.modified("viewer.desktop").unwrap()), case["modified"]);
        let p = store.read("viewer.desktop").unwrap();
        let props = json!([
            p.name,
            p.icon,
            p.command,
            p.working_folder,
            p.environment,
            p.terminal,
            p.categories,
            p.keywords,
            p.hidden,
            p.autostart
        ]);
        assert_eq!(props, case["props"], "{}", case["steps"]);
    }
}

#[test]
fn desktop_file_ids_are_checked_as_the_reference_checked_them() {
    let home = Home::new();
    let kde = home.root().join("system/applications/kde");
    std::fs::create_dir_all(&kde).unwrap();
    std::fs::write(kde.join("editor.desktop"), ENTRY).unwrap();
    let store = Overrides::new(home.dirs(), Some(vec![home.root().join("nothing"), home.root().join("system")]));
    for case in list(&cases()["override_ids"]) {
        let id = text(&case["id"]);
        let read = match store.read(id) {
            Ok(props) => json!({"value": props.name, "error": null}),
            Err(err) => json!({"value": null, "error": home.plain(&err.0)}),
        };
        assert_eq!(read, case["read"], "{id}");
        let modified = match store.modified(id) {
            Ok(flag) => json!({"value": flag, "error": null}),
            Err(err) => json!({"value": null, "error": home.plain(&err.0)}),
        };
        assert_eq!(modified, case["modified"], "{id}");
        assert_eq!(json!(app_overrides::id_paths(id)), case["paths"], "{id}");
    }
}

#[test]
fn privacy_saves_what_the_reference_saved() {
    let cases = cases();
    let case = &cases["privacy"];
    for expected in list(&case["folders"]) {
        let home = Home::new();
        std::fs::create_dir(home.root().join("Projects")).unwrap();
        std::fs::write(home.root().join("notes.txt"), "x").unwrap();
        let page = Privacy::new(&home.desktop);
        let key = if text(&expected["key"]) == "indexed_folders" { "indexed_folders" } else { "excluded_folders" };
        let value = text(&expected["value"]);
        let errors = json!([home.outcome(page.add_folder(key, value)), home.outcome(page.add_folder(key, value))]);
        assert_eq!(errors, expected["errors"], "{key} {value:?}");
        assert_eq!(home.config(), text(&expected["config"]), "{key} {value:?}");
    }
    for expected in list(&case["browsers"]) {
        let home = Home::new();
        let page = Privacy::new(&home.desktop);
        let desktop = &home.desktop;
        let errors: Vec<Value> = list(&expected["steps"])
            .iter()
            .map(|step| {
                let value = &step[1];
                home.outcome(match text(&step[0]) {
                    "set" => page.set_browsers(strings(value)),
                    "add" => page.add_browser(text(value)),
                    "toggle" => {
                        let key =
                            if text(&value[0]) == "web_suggestions" { "web_suggestions" } else { "browser_history" };
                        desktop.set_config("search", key, &ConfigValue::Bool(value[1].as_bool().unwrap()))
                    }
                    _ => {
                        let key =
                            if text(&value[0]) == "indexed_folders" { "indexed_folders" } else { "excluded_folders" };
                        desktop.set_config("search", key, &ConfigValue::List(strings(&value[1])))
                    }
                })
            })
            .collect();
        assert_eq!(json!(errors), expected["errors"], "{}", expected["steps"]);
        assert_eq!(home.config(), text(&expected["config"]), "{}", expected["steps"]);
        assert_eq!(choice_options(&page.spec(), "Read another browser"), expected["choices"]);
    }
    let home = Home::new();
    let page = Privacy::new(&home.desktop);
    assert_eq!(page.clear_usage(), Ok(text(&case["actions"]["cleared"]).to_owned()));
    assert_eq!(page.rebuild().err().map(|e| e.0), Some(text(&case["actions"]["rebuild"]).to_owned()));
}

#[test]
fn wallpaper_helpers_give_what_the_reference_gave() {
    let cases = cases();
    let case = &cases["wallpaper"];
    let home = Home::new();
    for name in ["a.png", "b.JPG", "c.jpeg", "d.webp", "e.gif", ".png", "x.tar.PNG"] {
        std::fs::write(home.root().join(name), PNG).unwrap();
    }
    std::fs::write(home.root().join("notes.txt"), "x").unwrap();
    std::fs::create_dir(home.root().join("dir.png")).unwrap();
    for expected in list(&case["images"]) {
        let found = match wp::check_image(text(&expected["value"]), home.root()) {
            Ok(path) => {
                json!({"value": expected["value"], "path": home.plain(&path.display().to_string()), "error": null})
            }
            Err(err) => json!({"value": expected["value"], "path": null, "error": home.plain(&err.0)}),
        };
        assert_eq!(&found, expected);
    }
    for expected in list(&case["monitors"]) {
        let page = Wallpaper::new(&home.desktop, Rc::new(|_argv: &[String]| Ok((0, String::new()))));
        let start = ConfigValue::List(vec!["eDP-1=~/d.webp".to_owned()]);
        home.desktop.set_config("wallpaper", "per_monitor", &start).unwrap();
        let errors: Vec<Value> =
            list(&expected["entries"]).iter().map(|e| home.outcome(page.add_monitor_image(text(e)))).collect();
        assert_eq!(json!(errors), expected["errors"], "{}", expected["entries"]);
        assert_eq!(home.config(), text(&expected["config"]), "{}", expected["entries"]);
    }
    for expected in list(&case["colours"]) {
        let found = match wp::check_colour(text(&expected["value"])) {
            Ok(colour) => json!({"value": expected["value"], "colour": colour, "error": null}),
            Err(err) => json!({"value": expected["value"], "colour": null, "error": err.0}),
        };
        assert_eq!(&found, expected);
    }
    for expected in list(&case["locks"]) {
        let conf = text(&expected["conf"]);
        assert_eq!(wp::with_lock_image(conf, Path::new("/home/u/lock.png")), text(&expected["with"]), "{conf:?}");
        assert_eq!(wp::lock_image(conf), text(&expected["image"]), "{conf:?}");
    }
}

#[test]
fn about_facts_read_as_the_reference_read_them() {
    let cases = cases();
    let case = &cases["about"];
    let dir = tempfile::tempdir().unwrap();
    for (i, expected) in list(&case["memory"]).iter().enumerate() {
        let path = dir.path().join(format!("meminfo{i}"));
        if let Some(content) = expected["text"].as_str() {
            std::fs::write(&path, content).unwrap();
        }
        assert_eq!(about::memory(&path), text(&expected["memory"]), "{expected}");
    }
    for (i, expected) in list(&case["model"]).iter().enumerate() {
        let dmi = dir.path().join(format!("dmi{i}"));
        std::fs::create_dir(&dmi).unwrap();
        for (name, key) in [("sys_vendor", "vendor"), ("product_name", "product")] {
            if let Some(content) = expected[key].as_str() {
                std::fs::write(dmi.join(name), content).unwrap();
            }
        }
        assert_eq!(about::model_name(&dmi), text(&expected["model"]), "{expected}");
    }
    for (i, expected) in list(&case["os"]).iter().enumerate() {
        let files: Vec<PathBuf> = list(&expected["files"])
            .iter()
            .enumerate()
            .map(|(j, content)| {
                let path = dir.path().join(format!("os{i}-{j}"));
                if let Some(content) = content.as_str() {
                    std::fs::write(&path, content).unwrap();
                }
                path
            })
            .collect();
        let paths: Vec<&Path> = files.iter().map(PathBuf::as_path).collect();
        assert_eq!(about::os_name(&paths), text(&expected["os"]), "{expected}");
    }
    for expected in list(&case["static"]) {
        assert_eq!(about::static_name(text(&expected["name"])), text(&expected["static"]), "{expected}");
    }
}
