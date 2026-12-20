//! The app's questions and notices: whether to quit, what went wrong, where a download went. GTK's
//! dialogs on Linux (the app runs GTK there), the system's elsewhere (rfd: NSAlert, MessageBox).
//!
//! `TRACEGATE_APP_CONFIRM=yes` or `no` answers the quit question without asking, and the notices are
//! logged only: for tests, where nobody is there to click. It may also name a file that holds the
//! answer, read each time (a test changes its answer so); `ask` there shows the dialog after all.

/// The answer tests give instead of a person, if any.
fn answered() -> Option<bool> {
    let given = std::env::var("TRACEGATE_APP_CONFIRM").ok()?;
    let answer = match given.as_str() {
        "yes" | "no" => given,
        path => std::fs::read_to_string(path).unwrap_or_default(),
    };
    match answer.trim() {
        "yes" => Some(true),
        "ask" => None,
        // A file not there yet, or saying something else, answers no: nothing quits by mistake.
        _ => Some(false),
    }
}

/// What quitting stops, for the question.
pub fn quit_detail(commands_running: usize) -> String {
    let stopped = match commands_running {
        0 => "No command runs now.".to_string(),
        1 => "1 command runs now: it is stopped, and run again when Tracegate starts.".to_string(),
        n => format!("{n} commands run now: they are stopped, and run again when Tracegate starts."),
    };
    format!("{stopped} Agents connected over MCP lose Tracegate until it is started again, and nothing is published meanwhile.")
}

/// Asks whether to quit Tracegate. True: quit.
pub fn quit(commands_running: usize) -> bool {
    let detail = quit_detail(commands_running);
    if let Some(answer) = answered() {
        tracing::info!("quit asked and answered '{}' without a dialog: {detail}", if answer { "yes" } else { "no" });
        return answer;
    }
    ask("Quit Tracegate?", &detail, "Quit")
}

/// Says that something went wrong (the app has no console to say it in).
pub fn error(text: &str) {
    tracing::error!("{text}");
    if answered().is_none() {
        tell("Tracegate", text, true);
    }
}

/// Says something worth knowing (where a download went).
pub fn info(title: &str, text: &str) {
    tracing::info!("{title}: {text}");
    if answered().is_none() {
        tell(title, text, false);
    }
}

#[cfg(target_os = "linux")]
fn ask(title: &str, detail: &str, yes: &str) -> bool {
    use gtk::prelude::*;
    let dialog = gtk::MessageDialog::new(
        None::<&gtk::Window>,
        gtk::DialogFlags::MODAL,
        gtk::MessageType::Question,
        gtk::ButtonsType::None,
        title,
    );
    dialog.set_secondary_text(Some(detail));
    dialog.add_button("Cancel", gtk::ResponseType::Cancel);
    dialog.add_button(yes, gtk::ResponseType::Accept);
    dialog.set_default_response(gtk::ResponseType::Cancel);
    dialog.set_keep_above(true);
    let answer = dialog.run();
    dialog.close();
    answer == gtk::ResponseType::Accept
}

#[cfg(target_os = "linux")]
fn tell(title: &str, text: &str, error: bool) {
    use gtk::prelude::*;
    let kind = if error { gtk::MessageType::Error } else { gtk::MessageType::Info };
    let dialog = gtk::MessageDialog::new(None::<&gtk::Window>, gtk::DialogFlags::MODAL, kind, gtk::ButtonsType::Ok, title);
    dialog.set_secondary_text(Some(text));
    dialog.set_keep_above(true);
    dialog.run();
    dialog.close();
}

#[cfg(not(target_os = "linux"))]
fn ask(title: &str, detail: &str, _yes: &str) -> bool {
    use rfd::{MessageButtons, MessageDialog, MessageDialogResult, MessageLevel};
    let answer = MessageDialog::new()
        .set_level(MessageLevel::Warning)
        .set_title(title)
        .set_description(detail)
        .set_buttons(MessageButtons::OkCancel)
        .show();
    answer == MessageDialogResult::Ok
}

#[cfg(not(target_os = "linux"))]
fn tell(title: &str, text: &str, error: bool) {
    use rfd::{MessageButtons, MessageDialog, MessageLevel};
    let level = if error { MessageLevel::Error } else { MessageLevel::Info };
    MessageDialog::new().set_level(level).set_title(title).set_description(text).set_buttons(MessageButtons::Ok).show();
}

#[cfg(test)]
mod tests {
    #[test]
    fn the_question_says_what_quitting_stops() {
        assert!(super::quit_detail(0).starts_with("No command runs now."));
        assert!(super::quit_detail(1).starts_with("1 command runs now: it is stopped"));
        assert!(super::quit_detail(3).starts_with("3 commands run now: they are stopped"));
        assert!(super::quit_detail(3).contains("MCP"));
    }
}
