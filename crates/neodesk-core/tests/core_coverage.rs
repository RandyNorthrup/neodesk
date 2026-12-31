// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! Behavioral unit & integration coverage for `neodesk-core`:
//! - TOML config schema, defaults, validation, settled bounds, strict mode, atomic write/load
//! - Theme literal adoption & template/CSS/Lua rendering (`theme::literals`)
//! - Theme surface adoption, apply, reload, error rollback & byte-identical restore (`theme::apply`)
//! - Hyprland / compositor Lua settings store (`compositor::hyprland_settings`)

use std::fs;
use std::path::Path;
use std::sync::{Arc, Mutex};

use neodesk_core::compositor::CompositorError;
use neodesk_core::compositor::hyprland_settings::{
    BACKUP_SUFFIX as HS_BACKUP_SUFFIX, Bind, Gesture, HyprSettings, INCLUDE_MARKER, MINIMISE_FOCUSED, SettingsError,
    Store, lua,
};
use neodesk_core::config::{self, Config, Limit, THEMED_SURFACES, Value};
use neodesk_core::paths::XdgDirs;
use neodesk_core::theme::apply::{self, CommandResult, Context};
use neodesk_core::theme::{literals, model};
use serde_json::{Map, json};
use tempfile::TempDir;

fn temp_xdg(root: &Path) -> XdgDirs {
    XdgDirs {
        home: root.to_path_buf(),
        config_home: root.join(".config"),
        cache_home: root.join(".cache"),
        state_home: root.join(".local/state"),
        data_home: root.join(".local/share"),
        runtime_dir: Some(root.join("runtime")),
    }
}

#[test]
fn config_render_parse_roundtrip_load_and_validation() {
    let tmp = TempDir::new().expect("tempdir");
    let cfg_path = tmp.path().join("neodesk/config.toml");

    // 1. load() auto-creates default config when missing and reloads cleanly.
    let created = config::load(&cfg_path).expect("auto-create default config");
    assert!(cfg_path.is_file());
    assert_eq!(created, Config::default());
    let strict_loaded = config::load_strict(&cfg_path).expect("strict reload default config");
    assert_eq!(strict_loaded, created);

    // 2. Render & strict round-trip across every section/field.
    let rendered = config::render(&created);
    let parsed = config::parse_strict(&rendered, &cfg_path).expect("parse rendered default");
    assert_eq!(parsed, created);
    config::write(&parsed, &cfg_path).expect("atomic config write");
    assert_eq!(config::load(&cfg_path).expect("reload written"), parsed);

    // 3. Settled minimum (`appearance.glass_blur < 10`): warns & clamps in parse(), rejected in parse_strict().
    let low_blur = "[appearance]\nglass_blur = 4\n";
    let read_res = config::read(low_blur, &cfg_path, false).expect("non-strict read clamps glass_blur");
    assert_eq!(read_res.config.appearance.glass_blur, config::GLASS_BLUR_MIN);
    assert_eq!(read_res.warnings.len(), 1);
    assert!(read_res.warnings[0].contains("glass_blur"));
    assert!(config::parse_strict(low_blur, &cfg_path).is_err());
    let parsed_non_strict = config::parse(low_blur, &cfg_path).expect("parse clamps settled key");
    assert_eq!(parsed_non_strict.appearance.glass_blur, config::GLASS_BLUR_MIN);

    // 4. Error paths: invalid TOML, unknown section, non-table section, unknown key, out-of-range,
    // invalid enum, invalid bool/int/float, duplicate list items.
    let invalid_cases = [
        "not = [valid toml",
        "[unknown_section]\nfoo = 1\n",
        "appearance = \"not-a-table\"\n",
        "[appearance]\nno_such_key = true\n",
        "[appearance]\ntheme = \"invalid-theme\"\n",
        "[appearance]\nglass_blur = 999\n",
        "[appearance]\nglass_blur = \"ten\"\n",
        "[appearance]\nglass_opacity = 9.5\n",
        "[appearance]\nglass_opacity = \"opaque\"\n",
        "[dock]\nauto_hide = \"yes\"\n",
        "[appearance]\nthemed_surfaces = [\"gtk\", \"gtk\"]\n",
        "[appearance]\nthemed_surfaces = [\"not-a-surface\"]\n",
        "[dock]\npins = [123]\n",
        "[dock]\npins = \"not-a-list\"\n",
    ];
    for case in invalid_cases {
        let err = config::parse_strict(case, &cfg_path).expect_err(&format!("expected error for:\n{case}"));
        assert_ne!(err.to_string(), "");
    }

    // 5. Value::python_repr, Limit Display, and strerror formatting.
    assert_eq!(Value::Bool(true).python_repr(), "True");
    assert_eq!(Value::Bool(false).python_repr(), "False");
    assert_eq!(Value::Int(42).python_repr(), "42");
    assert_eq!(Value::Float(1.5).python_repr(), "1.5");
    assert_eq!(Value::Str("slate".to_owned()).python_repr(), "'slate'");
    assert_eq!(Value::List(vec!["a".to_owned(), "b".to_owned()]).python_repr(), "('a', 'b')");
    assert_eq!(Limit::Int(10).to_string(), "10");
    assert_eq!(Limit::Float(0.5).to_string(), "0.5");
    let io_err = std::io::Error::from_raw_os_error(2);
    assert!(!config::strerror(&io_err).contains("os error"));
}

#[test]
fn theme_literals_adopt_render_css_and_lua() {
    let rose = model::builtin("rose-gold").expect("rose-gold");
    let slate = model::builtin("slate").expect("slate");
    let accent = rose.token("accent").expect("accent token");
    let bg = rose.token("bg").expect("bg token");

    // 1. adopt_template across 6-digit hex, 8-digit RGBA, 8-digit ARGB, hyprlang ##, rgba(), triplets, unknown.
    let src = format!(
        "hex=#{} rgba8=#{}cc argb8=#ff{} double=##{} fn=rgba({}ee) trip={} keep=#123456",
        accent.bare(),
        accent.bare(),
        bg.bare(),
        accent.bare(),
        bg.bare(),
        accent.triplet()
    );
    let adopted = literals::adopt_template(&src, &rose).expect("adopt_template");
    assert!(adopted.contains("hex=#{{accent}}"));
    assert!(adopted.contains("rgba8=#{{accent}}cc"));
    assert!(adopted.contains("argb8=#ff{{bg}}"));
    assert!(adopted.contains("double=##{{accent}}"));
    assert!(adopted.contains("fn=rgba({{bg}}ee)"));
    assert!(adopted.contains("trip={{accent_rgb}}"));
    assert!(adopted.contains("keep=#123456"));

    // 2. placeholders & render_template (direct, _rgb, derived mix with black/white/token).
    let tpl = "{{accent}} {{accent_rgb}} {{accent~bg:0.5}} {{accent~white:0.25_rgb}} {{bg~black:0.1}}";
    let names = literals::placeholders(tpl).expect("placeholders");
    assert!(names.contains("accent"));
    assert!(names.contains("accent_rgb"));
    assert!(names.contains("accent~bg:0.5"));
    let rendered = literals::render_template(tpl, &slate).expect("render_template");
    assert!(rendered.contains(&slate.token("accent").expect("slate accent").bare()));

    // Error branches in render_template & rgb_of.
    assert!(literals::render_template("{{no_such_token}}", &slate).is_err());
    assert!(literals::render_template("{{accent~bogus:0.5}}", &slate).is_err());
    assert!(literals::render_template("{{accent~bg:1.5}}", &slate).is_err());
    assert!(literals::rgb_of(&slate, "accent").is_ok());
    assert!(literals::rgb_of(&slate, "nonexistent").is_err());

    // 3. CSS adoption & definitions.
    let css_src = format!(
        "color: #{}; background: rgba({}, 0.85); border: rgb({}); raw: #010203;",
        accent.bare(),
        bg.triplet(),
        accent.triplet()
    );
    let css_adopted = literals::adopt_css(&css_src, &rose).expect("adopt_css");
    assert!(css_adopted.contains("@neodesk_accent"));
    assert!(css_adopted.contains("alpha(@neodesk_bg, 0.85)"));
    assert!(css_adopted.contains("#010203"));
    let css_defs = literals::css_definitions(&slate);
    assert!(css_defs.contains("@define-color neodesk_accent"));

    // 4. Lua adoption & table generation.
    let lua_src = format!("col = \"rgba({}ee)\"\nkeep = \"rgba(010203ff)\"", accent.bare());
    let lua_adopted = literals::adopt_lua(&lua_src, &rose).expect("adopt_lua");
    assert!(lua_adopted.contains("NEODESK.accent"));
    assert!(lua_adopted.contains("010203ff"));
    let lua_tbl = literals::lua_table(&slate);
    assert!(lua_tbl.contains("return {"));
    assert!(lua_tbl.contains("accent = \""));
}

#[test]
fn theme_apply_adopts_applies_reloads_and_restores_all_surfaces_byte_for_byte() {
    let tmp = TempDir::new().expect("tempdir");
    let dirs = temp_xdg(tmp.path());
    let rose = model::builtin("rose-gold").expect("rose-gold");
    let slate = model::builtin("slate").expect("slate");

    // Create fake Papirus-Dark source with 48x48 and 16x16 SVG icons + symlink alias + color variant to skip.
    let papirus = tmp.path().join("Papirus-Dark");
    let p48 = papirus.join("48x48/places");
    let p16 = papirus.join("16x16/places");
    fs::create_dir_all(&p48).expect("p48");
    fs::create_dir_all(&p16).expect("p16");
    fs::write(
        p48.join("folder.svg"),
        "<svg><path fill=\"#5294e2\"/><path fill=\"#4877b1\"/><path fill=\"#1d344f\"/></svg>",
    )
    .expect("folder.svg");
    fs::write(p48.join("folder-red.svg"), "<svg><path fill=\"#5294e2\"/></svg>").expect("variant");
    std::os::unix::fs::symlink("folder.svg", p48.join("inode-directory.svg")).expect("symlink alias");
    fs::write(p16.join("folder.svg"), "<svg><style>.ColorScheme-Text { color:#dfdfdf; }</style></svg>")
        .expect("16px folder");

    // Create pre-existing user configs for waybar, hyprland, mako, kitty so we prove byte-for-byte backup & restore!
    let waybar_path = dirs.config_home.join("waybar/style.css");
    let hypr_path = dirs.config_home.join("hypr/hyprland.lua");
    let mako_path = dirs.config_home.join("mako/config");
    let kitty_path = dirs.config_home.join("kitty/kitty.conf");
    for p in [&waybar_path, &hypr_path, &mako_path, &kitty_path] {
        fs::create_dir_all(p.parent().expect("parent")).expect("mkdir");
    }
    let orig_waybar = format!("* {{ color: #{}; }}\n", rose.token("accent").expect("a").bare());
    let orig_hypr = format!("hl.config({{ active = \"rgba({}ee)\" }})\n", rose.token("accent").expect("a").bare());
    let orig_mako = format!("border-color=#{}\n", rose.token("accent").expect("a").bare());
    let orig_kitty = "font_size 11.0\n";
    fs::write(&waybar_path, &orig_waybar).expect("waybar");
    fs::write(&hypr_path, &orig_hypr).expect("hypr");
    fs::write(&mako_path, &orig_mako).expect("mako");
    fs::write(&kitty_path, orig_kitty).expect("kitty");

    // Recording command runner (simulates gsettings get returning 'NeoDesk' on reload to trigger fallback bounce!).
    let calls: Arc<Mutex<Vec<Vec<String>>>> = Arc::new(Mutex::new(Vec::new()));
    let calls_ref = Arc::clone(&calls);
    let mut ctx = Context::new(dirs.clone(), apply::load_state(&dirs).expect("empty state"));
    ctx.icon_source = papirus;
    ctx.runner = Some(Box::new(move |argv, _timeout| {
        calls_ref.lock().expect("lock").push(argv.to_vec());
        if argv.len() >= 4 && argv[0] == "gsettings" && argv[1] == "get" {
            let out = if argv[3] == "gtk-theme" { "'Adwaita-dark'" } else { "'Papirus-Dark'" };
            CommandResult { code: 0, out: out.to_owned() }
        } else {
            CommandResult { code: 0, out: String::new() }
        }
    }));

    // 1. Apply rose-gold across all 9 surfaces + 1 unknown surface.
    let mut enabled: Vec<String> = THEMED_SURFACES.iter().map(|s| (*s).to_owned()).collect();
    enabled.push("unknown-surface".to_owned());
    let report = apply::apply_theme(&rose, &enabled, &mut ctx, &rose).expect("apply rose-gold");
    assert_eq!(report.done.len(), THEMED_SURFACES.len());
    assert_eq!(report.failed.len(), 1);
    assert_eq!(report.failed[0].0, "unknown-surface");

    // Verify icons, gtk themes, templates, generated colors, and persisted state.
    assert!(dirs.data_home.join("icons/NeoDesk/index.theme").is_file());
    assert!(dirs.data_home.join("icons/NeoDesk/48x48/places/inode-directory.svg").is_symlink());
    assert!(dirs.data_home.join("themes/NeoDesk/gtk-3.0/gtk.css").is_file());
    assert!(dirs.data_home.join("themes/NeoDesk-Glass/gtk-3.0/gtk.css").is_file());
    assert!(dirs.config_home.join("hypr/hyprlock.conf").is_file());
    assert!(dirs.config_home.join("hypr/hyprtoolkit.conf").is_file());
    let loaded_state = apply::load_state(&dirs).expect("load persisted state");
    assert_eq!(loaded_state.len(), THEMED_SURFACES.len());

    // 2. Switch to slate (already adopted -> fast re-render path) with gsettings returning 'NeoDesk' to cover fallback bounce.
    ctx.runner = Some(Box::new(|argv, _| {
        if argv.len() >= 2 && argv[0] == "gsettings" && argv[1] == "get" {
            CommandResult { code: 0, out: "'NeoDesk'".to_owned() }
        } else {
            CommandResult { code: 0, out: String::new() }
        }
    }));
    let all_valid: Vec<String> = THEMED_SURFACES.iter().map(|s| (*s).to_owned()).collect();
    let report2 = apply::apply_theme(&slate, &all_valid, &mut ctx, &rose).expect("apply slate");
    assert_eq!(report2.done.len(), THEMED_SURFACES.len());
    assert!(report2.failed.is_empty(), "unexpected failures: {:?}", report2.failed);
    let waybar_colors = fs::read_to_string(ctx.generated_dir().join("waybar-colors.css")).expect("waybar colors");
    assert!(waybar_colors.contains(&slate.token("accent").expect("slate accent").hex()));

    // 3. Restore everything -> original user files restored byte-for-byte & generated dirs removed!
    let restore_report = apply::restore(&mut ctx).expect("restore all");
    assert_eq!(restore_report.done.len(), THEMED_SURFACES.len());
    assert!(restore_report.failed.is_empty(), "unexpected restore failures: {:?}", restore_report.failed);
    assert_eq!(fs::read_to_string(&waybar_path).expect("restored waybar"), orig_waybar);
    assert_eq!(fs::read_to_string(&hypr_path).expect("restored hypr"), orig_hypr);
    assert_eq!(fs::read_to_string(&mako_path).expect("restored mako"), orig_mako);
    assert_eq!(fs::read_to_string(&kitty_path).expect("restored kitty"), orig_kitty);
    assert!(!dirs.data_home.join("icons/NeoDesk").exists());
    assert!(!dirs.data_home.join("themes/NeoDesk").exists());
    assert!(apply::load_state(&dirs).expect("empty after restore").is_empty());

    // 4. Error branches: missing papirus, failing sddm helper, absent hyprland.lua skipped cleanly (#369), corrupt state JSON.
    let mut err_ctx = Context::new(dirs.clone(), apply::State::new());
    err_ctx.icon_source = tmp.path().join("no-such-papirus");
    err_ctx.runner = Some(Box::new(|_, _| CommandResult { code: 1, out: "denied".to_owned() }));
    fs::remove_file(&hypr_path).expect("rm hypr");
    let targets = ["icons".to_owned(), "hyprland".to_owned(), "sddm".to_owned()];
    let err_report = apply::apply_theme(&slate, &targets, &mut err_ctx, &rose).expect("err_report");
    assert_eq!(err_report.failed.len(), 2);
    assert_eq!(err_report.done, Vec::<String>::new());
    assert!(!dirs.config_home.join("neodesk/generated/hyprland-colors.lua").exists());

    fs::write(dirs.state_dir().join(apply::STATE_FILE), "not-json").expect("corrupt");
    assert!(apply::load_state(&dirs).is_err());
    fs::write(dirs.state_dir().join(apply::STATE_FILE), "{\"gtk\": 42}").expect("non-object record");
    assert!(apply::load_state(&dirs).is_err());
}

#[test]
fn hyprland_settings_lua_serialization_and_store_roundtrip() {
    let tmp = TempDir::new().expect("tempdir");
    let dirs = temp_xdg(tmp.path());

    // 1. lua() value serialization + error cases.
    assert_eq!(lua(&json!(true), 0).expect("bool"), "true");
    assert_eq!(lua(&json!(false), 0).expect("bool"), "false");
    assert_eq!(lua(&json!(42), 0).expect("int"), "42");
    assert_eq!(lua(&json!("hi"), 0).expect("str"), "\"hi\"");
    assert_eq!(lua(&json!({}), 0).expect("empty obj"), "{}");
    assert_eq!(lua(&json!([1, "a"]), 0).expect("arr"), "{ 1, \"a\" }");
    assert!(lua(&json!({"1bad": 1}), 0).is_err());
    assert!(lua(&json!(null), 0).is_err());
    assert_ne!(SettingsError::Lua("x".to_owned()).to_string(), "");
    assert_ne!(SettingsError::Io("y".to_owned()).to_string(), "");
    assert_ne!(SettingsError::from(CompositorError("z".to_owned())).to_string(), "");

    // 2. Bind & Gesture rendering & HyprSettings JSON round-trip + invalid JSON rejection.
    let bind_norm = Bind { keys: "SUPER + E".to_owned(), command: "neodesk explorer".to_owned(), release: false };
    let bind_min = Bind { keys: "SUPER + M".to_owned(), command: MINIMISE_FOCUSED.to_owned(), release: true };
    assert!(bind_norm.render().contains("hl.dsp.exec_cmd"));
    assert!(bind_min.render().contains("hl.dsp.window.move"));
    assert!(bind_min.render().contains("release = true"));
    let gesture = Gesture { fingers: 3, direction: "horizontal".to_owned(), action: "workspace".to_owned() };
    assert!(gesture.render().contains("hl.gesture("));

    assert!(HyprSettings::from_json("not json").is_none());
    assert!(HyprSettings::from_json("{\"config\": {\"a\": null}}").is_none());
    assert!(HyprSettings::from_json("{\"env\": {\"A\": 1}}").is_none());

    // 3. Store::new() refuses to save when hyprland.lua does not exist, then adopts once present.
    let evals = Arc::new(Mutex::new(Vec::<String>::new()));
    let reloads = Arc::new(Mutex::new(0_usize));
    let evals_c = Arc::clone(&evals);
    let reloads_c = Arc::clone(&reloads);
    let mut store = Store::new(
        dirs.clone(),
        Box::new(move |code| {
            evals_c.lock().expect("lock").push(code.to_owned());
            Ok(())
        }),
        Box::new(move || {
            *reloads_c.lock().expect("lock") += 1;
            Ok(())
        }),
    );
    assert!(store.set_env("XCURSOR_SIZE", "24").is_err());

    let hypr_lua = store.hyprland_lua();
    fs::create_dir_all(hypr_lua.parent().expect("parent")).expect("mkdir");
    fs::write(&hypr_lua, "-- user hyprland.lua").expect("write hyprland.lua");

    store.set_option(&["input", "touchpad", "natural_scroll"], json!(true)).expect("set_option");
    assert_eq!(store.option(&["input", "touchpad", "natural_scroll"]), Some(json!(true)));
    let mut mon = Map::new();
    mon.insert("scale".to_owned(), json!(2));
    store.set_monitor("eDP-1", mon).expect("set_monitor");
    store.set_env("MOZ_ENABLE_WAYLAND", "1").expect("set_env");
    store.set_binds(vec![bind_norm.clone()]).expect("set_binds");
    store.set_shortcuts(vec![bind_min], &["SUPER + Q".to_owned(), "SUPER + Q".to_owned()]).expect("set_shortcuts");
    store.set_gestures(vec![gesture]).expect("set_gestures");
    store.reload().expect("reload");

    // Verify hyprland.lua got backup + single dofile marker, and JSON + Lua persist across Store reloads.
    let updated_hypr = fs::read_to_string(&hypr_lua).expect("read hyprland.lua");
    assert!(updated_hypr.contains(INCLUDE_MARKER));
    let backup = hypr_lua.with_file_name(format!("hyprland.lua{HS_BACKUP_SUFFIX}"));
    assert_eq!(fs::read_to_string(backup).expect("backup"), "-- user hyprland.lua");
    assert_eq!(store.settings.unbinds, vec!["SUPER + Q".to_owned()]);
    assert!(*reloads.lock().expect("lock") >= 3);
    assert!(!evals.lock().expect("lock").is_empty());

    // 4. Store::new_neodesk reloads stored settings and calls reload on set_option().
    let nd_reloads = Arc::new(Mutex::new(0_usize));
    let nd_reloads_c = Arc::clone(&nd_reloads);
    let mut nd_store = Store::new_neodesk(
        dirs,
        Box::new(move || {
            *nd_reloads_c.lock().expect("lock") += 1;
            Ok(())
        }),
    );
    assert_eq!(nd_store.option(&["input", "touchpad", "natural_scroll"]), Some(json!(true)));
    nd_store.set_option(&["input", "kb_layout"], json!("us")).expect("neodesk set_option");
    assert_eq!(*nd_reloads.lock().expect("lock"), 1);
    nd_store.set_apply_now(Box::new(|_| Err(CompositorError("refused".to_owned()))));
    assert!(nd_store.set_env("BAD", "1").is_err());
}
