use super::*;
use std::os::unix::fs::symlink;

fn chord(command: &str, prefix: bool, mods: &[&str], key: &str) -> Value {
    json!({"command": command, "prefix": prefix, "mods": mods, "key": key})
}

fn answer(config: &str) -> Value {
    resolve(Some(config))
        .expect("resolvable")
        .to_json(Source::Config)
}

fn commands(config: &str) -> Vec<Value> {
    answer(config)["commands"].as_array().unwrap().clone()
}

#[test]
fn built_in_defaults_when_there_is_no_file() {
    let defaults = resolve(None).unwrap().to_json(Source::Defaults);
    assert_eq!(defaults["source"], "defaults");
    assert_eq!(defaults["prefix"], json!({"mods": ["ctrl"], "key": "b"}));
    assert_eq!(defaults["unsupported"], json!([]));
    assert_eq!(
        defaults["commands"],
        json!([
            chord("new-tab", true, &[], "c"),
            chord("split-right", true, &[], "v"),
            chord("split-down", true, &[], "minus"),
            chord("tab-prev", true, &[], "p"),
            chord("tab-next", true, &[], "n"),
            chord("pane-left", true, &[], "h"),
            chord("pane-down", true, &[], "j"),
            chord("pane-up", true, &[], "k"),
            chord("pane-right", true, &[], "l"),
            chord("goto", true, &[], "g"),
        ])
    );
    assert_eq!(
        resolve(Some("")).unwrap().to_json(Source::Config)["commands"],
        defaults["commands"]
    );
}

/// Shaped like a real configuration: strings, arrays with Hangul substitutes, direct
/// shortcuts, disabled-by-omission actions and user commands whose text must stay private.
#[test]
fn a_real_configuration_with_hangul_substitutes_and_direct_shortcuts() {
    let config = r##"
onboarding = false
[theme]
name = "tokyo-night"

[keys]
prefix = "ctrl+p"
toggle_sidebar = "ctrl+b"
workspace_picker = ["prefix+w", "ctrl+n"]
goto = ["prefix+ctrl+g", "prefix+ctrl+ㅎ"]
next_agent = ["ctrl+a", "prefix+a", "ctrl+ㅁ", "prefix+ㅁ"]
new_tab = ["prefix+shift+t", "prefix+ㅆ"]
rename_tab = ["prefix+ctrl+t", "prefix+ㅅ"]
previous_tab = ["prefix+h", "prefix+ㅗ", "ctrl+shift+h"]
next_tab = ["prefix+l", "prefix+ㅣ", "ctrl+shift+l"]
previous_workspace = ["prefix+k", "prefix+ㅏ", "ctrl+shift+k"]
next_workspace = ["prefix+j", "prefix+ㅓ", "ctrl+shift+j"]
focus_pane_left = "prefix+left"
focus_pane_down = "prefix+down"
focus_pane_up = "prefix+up"
focus_pane_right = "prefix+right"
split_vertical = ["prefix+v", "prefix+ㅍ"]
split_horizontal = ["prefix+s", "prefix+ㄴ"]

[[keys.command]]
key = "prefix+d"
type = "plugin_action"
command = "SECRET-COMMAND --label private-argument"
description = "SECRET-DESCRIPTION"

[[keys.command]]
key = "prefix+p"
type = "shell"
command = "/home/someone/private/script"
"##;
    let answer = answer(config);
    assert_eq!(answer["source"], "config");
    assert_eq!(answer["prefix"], json!({"mods": ["ctrl"], "key": "p"}));
    assert_eq!(
        answer["commands"],
        json!([
            chord("new-tab", true, &["shift"], "t"),
            chord("new-tab", true, &[], "ㅆ"),
            chord("split-right", true, &[], "v"),
            chord("split-right", true, &[], "ㅍ"),
            chord("split-down", true, &[], "s"),
            chord("split-down", true, &[], "ㄴ"),
            chord("tab-prev", true, &[], "h"),
            chord("tab-prev", true, &[], "ㅗ"),
            chord("tab-prev", false, &["ctrl", "shift"], "h"),
            chord("tab-next", true, &[], "l"),
            chord("tab-next", true, &[], "ㅣ"),
            chord("tab-next", false, &["ctrl", "shift"], "l"),
            chord("pane-left", true, &[], "left"),
            chord("pane-down", true, &[], "down"),
            chord("pane-up", true, &[], "up"),
            chord("pane-right", true, &[], "right"),
            chord("goto", true, &["ctrl"], "g"),
            chord("goto", true, &["ctrl"], "ㅎ"),
        ])
    );
    let text = answer.to_string();
    for private in [
        "SECRET",
        "private-argument",
        "/home/someone",
        "plugin_action",
        "tokyo",
    ] {
        assert!(!text.contains(private), "{private} leaked");
    }
}

#[test]
fn strings_arrays_and_disabled_bindings() {
    // An empty string or array turns the action off, including its default.
    assert!(!commands("[keys]\nnew_tab = \"\"")
        .iter()
        .any(|c| c["command"] == "new-tab"));
    assert!(!commands("[keys]\nnew_tab = []")
        .iter()
        .any(|c| c["command"] == "new-tab"));
    assert_eq!(
        commands("[keys]\nnew_tab = [\"\", \"prefix+y\"]")
            .iter()
            .filter(|c| c["command"] == "new-tab")
            .collect::<Vec<_>>(),
        vec![&chord("new-tab", true, &[], "y")]
    );
    // A string and a one-element array mean the same thing.
    assert_eq!(
        commands("[keys]\ngoto = \"prefix+y\""),
        commands("[keys]\ngoto = [\"prefix+y\"]")
    );
    // Bindings herdr disables for being malformed are dropped, the valid ones stay.
    let kept = commands(
        "[keys]\nnew_tab = [\"prefix+ㅆㅆ\", \"prefix\", \"prefix+\", \"+t\", \"prefix+pageup\", \"prefix+y\"]",
    );
    assert_eq!(
        kept.iter()
            .filter(|c| c["command"] == "new-tab")
            .collect::<Vec<_>>(),
        vec![&chord("new-tab", true, &[], "y")]
    );
}

#[test]
fn configurations_that_cannot_be_read_with_confidence_are_unavailable() {
    for broken in [
        "[keys\nnew_tab = 1",
        "[keys]\nnew_tab = 3",
        "[keys]\nnew_tab = [1]",
        "[keys]\nnew_tab = { a = 1 }",
        "keys = 3",
        "[keys]\nprefix = 5",
        "[keys]\nprefix = \"\"",
        "[keys]\nprefix = \"prefix+p\"",
        "[keys]\nprefix = [\"ctrl+a\", \"ctrl+x\"]",
        "[keys]\nprefix = []",
        "[keys]\ncommand = \"nope\"",
        "[[keys.command]]\nkey = 4",
    ] {
        assert!(resolve(Some(broken)).is_none(), "{broken}");
    }
    // A single prefix in an array is fine; so is a Hangul prefix.
    assert!(resolve(Some("[keys]\nprefix = [\"ctrl+a\"]")).is_some());
    assert_eq!(
        answer("[keys]\nprefix = \"ㅔ\"")["prefix"],
        json!({"mods": [], "key": "ㅔ"})
    );
    assert_eq!(
        answer("[keys]\nprefix = \"f12\"")["prefix"],
        json!({"mods": [], "key": "f12"})
    );
}

#[test]
fn direct_printable_keys_do_not_swallow_normal_typing() {
    for name in ["space", "minus", "comma", "plus", "ampersand", "backtick"] {
        let config = format!(
            "[keys]\nnew_tab = [\"{name}\", \"shift+{name}\", \"ctrl+{name}\", \"prefix+{name}\"]"
        );
        let kept: Vec<_> = commands(&config)
            .into_iter()
            .filter(|c| c["command"] == "new-tab")
            .collect();
        assert_eq!(
            kept,
            [
                chord("new-tab", false, &["ctrl"], name),
                chord("new-tab", true, &[], name)
            ]
        );
    }
}

#[test]
fn binding_syntax_is_canonical_or_dropped() {
    let one = |text: &str| parse(text, Kind::Action);
    let chord = |prefix, mods, key: &str| {
        Some(vec![Chord {
            prefix,
            mods,
            key: key.into(),
        }])
    };
    assert_eq!(
        one("prefix+ctrl+shift+left"),
        chord(true, CTRL | SHIFT, "left")
    );
    assert_eq!(
        one("alt+ctrl+shift+super+t"),
        chord(false, CTRL | ALT | SHIFT | SUPER, "t")
    );
    assert_eq!(one("prefix+minus"), chord(true, 0, "minus"));
    assert_eq!(one("prefix+-"), chord(true, 0, "minus"));
    assert_eq!(one("prefix++"), chord(true, 0, "plus"));
    assert_eq!(one("ctrl++"), chord(false, CTRL, "plus"));
    assert_eq!(one("prefix+f13"), chord(true, 0, "f13"));
    assert_eq!(one("f5"), chord(false, 0, "f5"));
    assert_eq!(one("ctrl+ㅆ"), chord(false, CTRL, "ㅆ"));
    assert_eq!(one("prefix+T"), chord(true, SHIFT, "t"));
    assert_eq!(one("Ctrl+t"), chord(false, CTRL, "t"));
    assert_eq!(one("prefix+Left"), chord(true, 0, "left"));
    assert_eq!(one("prefix+Shift+t"), one("prefix+T"));
    assert_eq!(
        parse("Ctrl+P", Kind::Prefix),
        parse("ctrl+shift+p", Kind::Prefix)
    );
    for rejected in [
        "",
        "+",
        "++",
        "t",
        "shift+t",
        "ctrl+",
        "prefix",
        "prefix+",
        "prefix + t",
        "Prefix+Shift+T",
        "prefix+ㅆㅆ",
        "prefix+pageup",
        "prefix+delete",
        "cmd+t",
        "prefix+meta+t",
        "prefix+f0",
        "prefix+f25",
        "prefix+f01",
        "prefix+f+1",
        "ctrl+prefix+t",
        "prefix+prefix+t",
        "prefix+t+t",
        "prefix+1..9",
        "prefix+ctrl+\u{7}",
    ] {
        assert_eq!(one(rejected), None, "{rejected:?}");
    }
    // Ranges only exist for indexed actions.
    assert_eq!(parse("prefix+alt+1..9", Kind::Indexed).unwrap().len(), 9);
    // The prefix key is a bare key or a chord, never a prefix binding.
    assert_eq!(parse("prefix+x", Kind::Prefix), None);
    assert_eq!(parse("ㅔ", Kind::Prefix).unwrap()[0].key, "ㅔ");
}

#[test]
fn conflicts_never_expose_a_binding_herdr_may_not_run() {
    // A default gives way to something the user bound (herdr's default `settings` is prefix+s).
    assert!(
        commands("[keys]\nsplit_horizontal = \"prefix+s\"").contains(&chord(
            "split-down",
            true,
            &[],
            "s"
        ))
    );
    // The user's explicit binding of another action removes a default of ours.
    assert!(!commands("[keys]\nrename_workspace = \"prefix+c\"")
        .iter()
        .any(|c| c["command"] == "new-tab"));
    // Two explicit actions on one key leave a winner herdr picks; expose neither.
    let both = commands("[keys]\nnew_tab = \"prefix+z\"\nprevious_tab = \"prefix+z\"");
    assert!(!both.iter().any(|c| c["key"] == "z"));
    let unsupported = commands("[keys]\nnew_tab = \"prefix+z\"\nrename_pane = \"prefix+z\"");
    assert!(!unsupported.iter().any(|c| c["key"] == "z"));
    // The prefix key is reserved in prefix mode and cannot be a direct binding either.
    let reserved = commands(
        "[keys]\nprefix = \"ctrl+p\"\nnew_tab = [\"prefix+ctrl+p\", \"ctrl+p\", \"prefix+y\"]",
    );
    assert_eq!(
        reserved
            .iter()
            .filter(|c| c["command"] == "new-tab")
            .collect::<Vec<_>>(),
        vec![&chord("new-tab", true, &[], "y")]
    );
    // A custom command loses to a built-in action but still displaces a default.
    assert!(commands(
        "[keys]\nnew_tab = \"prefix+d\"\n[[keys.command]]\nkey = \"prefix+d\"\ncommand = \"x\""
    )
    .contains(&chord("new-tab", true, &[], "d")));
    assert!(
        !commands("[[keys.command]]\nkey = \"prefix+n\"\ncommand = \"x\"")
            .iter()
            .any(|c| c["command"] == "tab-next")
    );
    // The same key listed twice is one binding.
    assert_eq!(
        commands("[keys]\nnew_tab = [\"prefix+y\", \"prefix+y\"]")
            .iter()
            .filter(|c| c["command"] == "new-tab")
            .count(),
        1
    );
}

#[test]
fn the_config_location_follows_herdrs_lookup() {
    let home = Path::new("/home/user");
    let env = |pairs: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            pairs
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    };
    assert_eq!(
        locate(env(&[]), home),
        Location::File("/home/user/.config/herdr/config.toml".into())
    );
    assert_eq!(
        locate(env(&[("XDG_CONFIG_HOME", "/xdg")]), home),
        Location::File("/xdg/herdr/config.toml".into())
    );
    assert_eq!(
        locate(
            env(&[
                ("XDG_CONFIG_HOME", "/xdg"),
                ("HERDR_CONFIG_PATH", "/etc/h.toml")
            ]),
            home
        ),
        Location::File("/etc/h.toml".into())
    );
    assert_eq!(
        locate(env(&[("HERDR_CONFIG_PATH", "")]), home),
        Location::Absent
    );
    // Relative values depend on the herdr server's working directory.
    assert_eq!(
        locate(env(&[("HERDR_CONFIG_PATH", "c.toml")]), home),
        Location::Unknown
    );
    assert_eq!(
        locate(env(&[("XDG_CONFIG_HOME", "rel")]), home),
        Location::Unknown
    );
    assert_eq!(
        locate(env(&[("XDG_CONFIG_HOME", "")]), home),
        Location::Unknown
    );
}

#[test]
fn explicit_config_path_opens_the_file_instead_of_a_directory() {
    let dir = tempfile::tempdir().unwrap();
    let file = dir.path().join("custom.toml");
    std::fs::write(&file, "[keys]\nprefix = 'ctrl+p'\n").unwrap();
    let location = locate(
        |name| (name == "HERDR_CONFIG_PATH").then(|| file.clone().into_os_string()),
        dir.path(),
    );
    let result = load(&location);
    assert_eq!(result["source"], "config");
    assert_eq!(result["prefix"], json!({"mods":["ctrl"], "key":"p"}));
}

#[test]
fn loading_reads_only_a_bounded_regular_file_of_this_user() {
    let dir = tempfile::tempdir().unwrap();
    let file = |name: &str, bytes: &[u8]| {
        let path = dir.path().join(name);
        std::fs::write(&path, bytes).unwrap();
        Location::File(path)
    };
    let source = |location: &Location| load(location)["source"].as_str().unwrap().to_owned();

    assert_eq!(source(&Location::Absent), "defaults");
    assert_eq!(source(&Location::Unknown), "unavailable");
    assert_eq!(
        source(&Location::File(dir.path().join("missing.toml"))),
        "defaults"
    );
    assert_eq!(
        source(&Location::File(dir.path().join("missing/inner.toml"))),
        "defaults"
    );
    // A path whose parent is a file is just as absent.
    let plain = file("plain.toml", b"[keys]\nprefix = \"ctrl+a\"\n");
    assert_eq!(
        load(&plain)["prefix"],
        json!({"mods": ["ctrl"], "key": "a"})
    );
    assert_eq!(source(&plain), "config");
    assert_eq!(
        source(&Location::File(dir.path().join("plain.toml/inner"))),
        "defaults"
    );
    // Symlinked dotfiles are normal.
    symlink(dir.path().join("plain.toml"), dir.path().join("link.toml")).unwrap();
    assert_eq!(
        source(&Location::File(dir.path().join("link.toml"))),
        "config"
    );
    // Oversized, non-UTF-8, unparsable, directory and FIFO inputs are unavailable.
    let mut big = b"# ".to_vec();
    big.resize(MAX_CONFIG_BYTES as usize + 1, b'x');
    assert_eq!(source(&file("big.toml", &big)), "unavailable");
    assert_eq!(source(&file("latin.toml", b"# \xff\xfe")), "unavailable");
    assert_eq!(source(&file("bad.toml", b"[keys")), "unavailable");
    assert_eq!(
        source(&Location::File(dir.path().to_owned())),
        "unavailable"
    );
    let fifo = dir.path().join("fifo.toml");
    nix::unistd::mkfifo(&fifo, nix::sys::stat::Mode::from_bits_truncate(0o600)).unwrap();
    assert_eq!(source(&Location::File(fifo)), "unavailable");
    // Exactly at the limit is accepted.
    let mut limit = b"# ".to_vec();
    limit.resize(MAX_CONFIG_BYTES as usize, b'x');
    assert_eq!(source(&file("limit.toml", &limit)), "config");
}
