// The file and message dialogs, built out of GTK's own choosers.

use super::*;
/// One "Name|*.ext;*.ext" entry, as the managed side builds them, becomes a GTK filter.
fn add_filter(dialog: &gtk::FileChooserDialog, spec: &str) {
    let (name, patterns) = match spec.split_once('|') {
        Some((name, patterns)) => (name, patterns),
        None => (spec, ""),
    };

    let filter = gtk::FileFilter::new();
    filter.set_name(Some(if name.is_empty() { patterns } else { name }));

    for pattern in patterns.split(';').filter(|pattern| !pattern.is_empty()) {
        filter.add_pattern(pattern);
    }

    dialog.add_filter(filter);
}

fn chooser(
    title: &str,
    default_path: &str,
    action: gtk::FileChooserAction,
    accept: &str,
    filters: &[*const c_char],
    multi_select: bool,
) -> Vec<String> {
    let mut paths = Vec::new();

    with(|window| {
        let dialog = gtk::FileChooserDialog::new(Some(title), Some(&window.window), action);

        dialog.add_buttons(&[
            ("_Cancel", gtk::ResponseType::Cancel),
            (accept, gtk::ResponseType::Accept),
        ]);

        dialog.set_select_multiple(multi_select);
        dialog.set_modal(true);

        if !default_path.is_empty() {
            dialog.set_current_folder(default_path);
        }

        for spec in filters {
            if let Some(spec) = text(*spec) {
                add_filter(&dialog, &spec);
            }
        }

        if dialog.run() == gtk::ResponseType::Accept {
            for name in dialog.filenames() {
                paths.push(name.to_string_lossy().into_owned());
            }
        }

        dialog.close();
    });

    paths
}

pub fn show_open_file(
    title: &str,
    default_path: &str,
    multi_select: bool,
    filters: &[*const c_char],
) -> Vec<String> {
    chooser(
        title,
        default_path,
        gtk::FileChooserAction::Open,
        "_Open",
        filters,
        multi_select,
    )
}

pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
    chooser(
        title,
        default_path,
        gtk::FileChooserAction::SelectFolder,
        "_Select",
        &[],
        multi_select,
    )
}

pub fn show_save_file(
    title: &str,
    default_path: &str,
    filters: &[*const c_char],
) -> Option<String> {
    chooser(
        title,
        default_path,
        gtk::FileChooserAction::Save,
        "_Save",
        filters,
        false,
    )
    .into_iter()
    .next()
}

/// The values are the ones in the Photino header: Cancel is -1 and the rest count up from zero.
pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
    let message_type = match icon {
        1 => gtk::MessageType::Warning,
        2 => gtk::MessageType::Error,
        3 => gtk::MessageType::Question,
        _ => gtk::MessageType::Info,
    };

    let buttons_type = match buttons {
        1 => gtk::ButtonsType::OkCancel,
        2 => gtk::ButtonsType::YesNo,
        3 => gtk::ButtonsType::None,
        4 => gtk::ButtonsType::OkCancel,
        5 => gtk::ButtonsType::None,
        _ => gtk::ButtonsType::Ok,
    };

    let mut answer = -1;

    with(|window| {
        let dialog = gtk::MessageDialog::new(
            Some(&window.window),
            gtk::DialogFlags::MODAL,
            message_type,
            buttons_type,
            text,
        );

        dialog.set_title(title);

        if buttons == 3 {
            dialog.add_button("_Yes", gtk::ResponseType::Yes);
            dialog.add_button("_No", gtk::ResponseType::No);
            dialog.add_button("_Cancel", gtk::ResponseType::Cancel);
        } else if buttons == 5 {
            dialog.add_button("_Abort", gtk::ResponseType::Reject);
            dialog.add_button("_Retry", gtk::ResponseType::Accept);
            dialog.add_button("_Ignore", gtk::ResponseType::Other(1));
        }

        answer = match (buttons, dialog.run()) {
            (5, gtk::ResponseType::Reject) => 3,
            (5, gtk::ResponseType::Accept) => 4,
            (5, gtk::ResponseType::Other(_)) => 5,
            (4, gtk::ResponseType::Accept) => 4,
            (_, gtk::ResponseType::Accept) => 0,
            (_, gtk::ResponseType::Yes) => 1,
            (_, gtk::ResponseType::No) => 2,
            _ => -1,
        };

        dialog.close();
    });

    answer
}
