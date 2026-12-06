use super::*;

#[test]
fn empty_file_gives_defaults() {
    assert_eq!(Config::from_toml("").unwrap(), Config::default());
}

#[test]
fn default_config_file_parses_and_matches_defaults() {
    let text = include_str!("../../../../resources/default-config.toml");
    assert_eq!(Config::from_toml(text).unwrap(), Config::default());
}

#[test]
fn partial_tables_keep_other_defaults() {
    let config = Config::from_toml(
        r#"
            [input.keyboard]
            xkb_layout = "us,de"
            "#,
    )
    .unwrap();
    assert_eq!(config.input.keyboard.xkb_layout, "us,de");
    assert_eq!(config.input.keyboard.repeat_rate, 25);
    assert_eq!(config.programs.terminal, vec!["gnome-terminal".to_string()]);
    assert!(!config.clipboard.primary_selection);
}

#[test]
fn autostart_and_primary_selection_parse() {
    let config = Config::from_toml(
        r#"
            [programs]
            autostart = [["gnome-terminal"], ["mako", "--anchor", "top-right"]]

            [clipboard]
            primary_selection = true
            "#,
    )
    .unwrap();
    assert_eq!(config.programs.autostart.len(), 2);
    assert_eq!(config.programs.autostart[1][0], "mako");
    assert!(config.clipboard.primary_selection);
}

#[test]
fn plugins_and_plugin_tables() {
    let config = Config::from_toml(
        r#"
            [plugins]
            wm = "cascade"
            decorator = "none"

            [plugin.keybinds.bind]
            "Mod+D" = { spawn = ["fuzzel"] }
            "#,
    )
    .unwrap();
    assert_eq!(config.plugins.wm, "cascade");
    assert_eq!(config.plugins.input_filters, vec!["keybinds".to_string()]);
    assert!(config.plugin["keybinds"].contains_key("bind"));
}

#[test]
fn missing_file_is_defaults_but_broken_file_is_an_error() {
    let dir = std::env::temp_dir().join(format!("waycore-config-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    assert_eq!(
        Config::try_load(&dir.join("absent.toml"), &toml::Table::new()).unwrap(),
        Config::default()
    );
    let broken = dir.join("broken.toml");
    std::fs::write(&broken, "[programs\n").unwrap();
    assert!(Config::try_load(&broken, &toml::Table::new()).is_err());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn outputs_and_input_devices_parse() {
    let config = Config::from_toml(
        r#"
            [input.touchpad]
            natural_scroll = true

            [output."DP-1"]
            mode = "2560x1440@143.9"
            position = [0, 0]
            scale = 1.5
            transform = "90"
            "#,
    )
    .unwrap();
    assert!(config.input.touchpad.tap, "defaults kept");
    assert!(config.input.touchpad.natural_scroll);
    let dp = &config.output["DP-1"];
    assert_eq!(
        ModeSpec::parse(dp.mode.as_deref().unwrap()),
        Some(ModeSpec {
            width: 2560,
            height: 1440,
            refresh: Some(143.9)
        })
    );
    assert_eq!(dp.position, Some([0, 0]));
}

#[test]
fn bad_output_values_are_rejected() {
    assert!(Config::from_toml("[output.X]\nmode = \"big\"").is_err());
    assert!(Config::from_toml("[output.X]\nscale = 0").is_err());
    assert!(Config::from_toml("[output.X]\ntransform = \"sideways\"").is_err());
    assert!(Config::from_toml("[input.mouse]\naccel_speed = 3.0").is_err());
    assert_eq!(ModeSpec::parse("1920x1080").map(|m| m.refresh), Some(None));
}

#[test]
fn xwayland_is_on_by_default_and_can_be_turned_off() {
    assert!(Config::default().xwayland.enabled);
    assert!(
        !Config::from_toml("[xwayland]\nenabled = false")
            .unwrap()
            .xwayland
            .enabled
    );
}

#[test]
fn user_file_is_laid_over_desktop_defaults() {
    let defaults: toml::Table = toml::from_str(
        r#"
            [plugins]
            wm = "desk-wm"
            input_filters = ["desk-keys"]
            [programs]
            terminal = ["desk-term"]
            [plugin.desk-wm]
            gap = 8
            border = 2
            "#,
    )
    .unwrap();
    // No file: the desktop's defaults, with Waycore's for everything else.
    let config = Config::from_defaults(&defaults).unwrap();
    assert_eq!(config.plugins.wm, "desk-wm");
    assert_eq!(config.input, Input::default());
    // A file: tables merge key by key, arrays and values replace.
    let config = Config::from_toml_over(
        &defaults,
        r#"
            [plugins]
            input_filters = []
            [plugin.desk-wm]
            gap = 0
            "#,
    )
    .unwrap();
    assert_eq!(config.plugins.wm, "desk-wm");
    assert!(config.plugins.input_filters.is_empty());
    assert_eq!(config.programs.terminal, ["desk-term"]);
    let wm = &config.plugin["desk-wm"];
    assert_eq!(wm["gap"].as_integer(), Some(0));
    assert_eq!(wm["border"].as_integer(), Some(2));
}

#[test]
fn watch_follows_folders_created_after_it_started() {
    use std::{sync::mpsc, time::Duration};

    let root = std::env::temp_dir().join(format!("waycore-watch-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    std::fs::create_dir_all(&root).unwrap();
    let file = root.join("a/b/config.toml");
    let (tx, rx) = mpsc::channel();
    let start = |tx: mpsc::Sender<WatchEvent>| {
        watch(&file, move |e| {
            let _ = tx.send(e);
        })
        .unwrap()
    };
    // Waits for `want`, skipping other events; panics after a while.
    let expect = |want: WatchEvent| loop {
        match rx.recv_timeout(Duration::from_secs(5)) {
            Ok(e) if e == want => break,
            Ok(_) => continue,
            Err(_) => panic!("no {want:?} event"),
        }
    };

    let w = start(tx.clone());
    assert_eq!(w.watched_dir(), root);
    std::fs::create_dir(root.join("a")).unwrap();
    expect(WatchEvent::Rearm);

    let w = start(tx.clone());
    assert_eq!(w.watched_dir(), root.join("a"));
    std::fs::create_dir(root.join("a/b")).unwrap();
    expect(WatchEvent::Rearm);

    let w = start(tx.clone());
    assert_eq!(w.watched_dir(), root.join("a/b"));
    std::fs::write(&file, "").unwrap();
    expect(WatchEvent::Changed);

    // Deleting the config folder asks for a new watch, one level up.
    std::fs::remove_dir_all(root.join("a/b")).unwrap();
    expect(WatchEvent::Rearm);
    drop(w);
    assert_eq!(start(tx).watched_dir(), root.join("a"));
    let _ = std::fs::remove_dir_all(&root);
}

#[test]
fn typos_are_rejected() {
    assert!(Config::from_toml("[input.keyboard]\nxkb_layuot = \"de\"").is_err());
}
