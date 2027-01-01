// SPDX-License-Identifier: MIT
// Copyright (c) 2026 Randy Northrup

//! The agent prompt on its own, for the outside-in tests (`tests/ui/test_shell_prompt.py`).
//!
//! In the desktop process the prompt is asked by Settings and the network and Bluetooth agents, which its Python
//! part still serves; this program asks it the questions the Python scenarios ask (`tests/ui/prompt_behaviour.py`,
//! `prompt_show.py`) so the tests drive it with real keys, clicks and the accessibility tree.
//!
//! `prompt_demo behaviour`: four questions in a row (a Wi-Fi password, a PIN, a confirmation, a VPN password).
//! `prompt_demo show THEME`: one VPN question with a user name, in THEME.
//! Each answer is printed as `answer JSON` (`null` when cancelled). Lines on stdin: `ask NAME` asks a question
//! again, `withdraw NAME` withdraws it.

use std::cell::RefCell;
use std::collections::HashMap;
use std::io::{BufRead, Write};
use std::rc::Rc;

use neodesk_core::config::Config;
use neodesk_core::theme::model;
use neodesk_shell::ui::prompt::{Answer, Field, Prompt, Question};
use neodesk_shell::ui::style::Stylesheet;
use serde_json::{Map, Value, json};

fn field(key: &str, label: &str, secret: bool, value: &str) -> Field {
    Field { key: key.into(), label: label.into(), secret, value: value.into() }
}

fn say(line: &str) {
    let mut out = std::io::stdout().lock();
    let _ = writeln!(out, "{line}");
    let _ = out.flush();
}

fn answered(answer: Option<Answer>) {
    let value = answer.map_or(Value::Null, |answer| {
        let values: Map<String, Value> = answer.values.into_iter().map(|(k, v)| (k, Value::String(v))).collect();
        json!({"values": values, "remember": answer.remember})
    });
    say(&format!("answer {value}"));
}

fn question(title: &str, message: &str, fields: Vec<Field>, confirm: &str, remember: Option<&str>) -> Rc<Question> {
    Rc::new(Question {
        title: title.into(),
        message: message.into(),
        fields,
        confirm_label: confirm.into(),
        cancel_label: "Cancel".into(),
        danger: false,
        remember_label: remember.map(Into::into),
        on_answer: Box::new(answered),
    })
}

fn main() -> std::process::ExitCode {
    match run() {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(err) => {
            let _ = writeln!(std::io::stderr(), "prompt_demo: {err}");
            std::process::ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let show = args.first().is_some_and(|mode| mode == "show");
    let theme_name = args.get(1).map_or(if show { "forest-green" } else { "powder-blue" }, String::as_str);
    gtk::init().map_err(|err| err.to_string())?;
    let theme = model::builtin(theme_name).map_err(|err| err.to_string())?;
    let _stylesheet = Stylesheet::new(theme, Config::default().appearance).map_err(|_| "no display")?;
    let prompt = Prompt::new();
    let questions: Vec<(&str, Rc<Question>)> = if show {
        let fields = vec![field("user", "User name", false, ""), field("password", "Password", true, "")];
        vec![("vpn", question("Office", "VPN: enter the password", fields, "Connect", Some("Save password")))]
    } else {
        vec![
            (
                "wifi",
                question(
                    "HomeNet",
                    "Wi-Fi: enter the password",
                    vec![field("psk", "Password", true, "")],
                    "Connect",
                    Some("Save password"),
                ),
            ),
            (
                "pin",
                question("Pair with Keyboard", "Enter the PIN", vec![field("pin", "PIN", false, "0000")], "Pair", None),
            ),
            ("confirm", question("Pair with Phone?", "Check that Phone shows 004242.", vec![], "Pair", None)),
            (
                "gone",
                question("Office", "VPN password", vec![field("password", "Password", true, "")], "Connect", None),
            ),
        ]
    };
    let by_name: HashMap<String, Rc<Question>> =
        questions.iter().map(|(n, q)| ((*n).to_owned(), Rc::clone(q))).collect();
    for (_, asked) in &questions {
        prompt.ask(Rc::clone(asked));
    }
    let (lines, commands) = std::sync::mpsc::channel::<String>();
    std::thread::spawn(move || {
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            if lines.send(line).is_err() {
                break;
            }
        }
    });
    let main_loop = glib::MainLoop::new(None, false);
    let pending = RefCell::new(commands);
    glib::timeout_add_local(std::time::Duration::from_millis(20), move || {
        while let Ok(line) = pending.borrow_mut().try_recv() {
            match line.split_once(' ') {
                Some(("ask", name)) if by_name.contains_key(name) => prompt.ask(Rc::clone(&by_name[name])),
                Some(("withdraw", name)) if by_name.contains_key(name) => prompt.withdraw(&by_name[name]),
                _ => say(&format!("unknown command {line:?}")),
            }
            say("ok");
        }
        glib::ControlFlow::Continue
    });
    say("ready");
    main_loop.run();
    Ok(())
}
