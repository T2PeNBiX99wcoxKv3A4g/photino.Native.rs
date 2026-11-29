// macOS dialogs: the open, save and message panels the managed side shows.

use super::*;

fn file_types(filters: &[*const c_char]) -> Option<Retained<NSArray<NSString>>> {
    let mut types = Vec::new();

    for spec in filters.iter().filter_map(|spec| text(*spec)) {
        let (_, patterns) = spec.split_once('|').unwrap_or(("", spec.as_str()));

        for pattern in patterns.split(';').filter(|pattern| !pattern.is_empty()) {
            types.push(NSString::from_str(pattern.trim_start_matches("*.")));
        }
    }

    (!types.is_empty()).then(|| NSArray::from_retained_slice(&types))
}

pub fn show_open_file(
    title: &str,
    default_path: &str,
    multi_select: bool,
    filters: &[*const c_char],
) -> Vec<String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };

    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setCanChooseFiles(true);
    panel.setCanChooseDirectories(false);
    panel.setAllowsMultipleSelection(multi_select);

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if let Some(types) = file_types(filters) {
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
    }

    if panel.runModal() != NSModalResponseOK {
        return Vec::new();
    }

    let mut paths = Vec::new();

    let urls = panel.URLs();

    {
        for url in urls.iter() {
            if let Some(path) = url.path() {
                paths.push(path.to_string());
            }
        }
    }

    paths
}

pub fn show_open_folder(title: &str, default_path: &str, multi_select: bool) -> Vec<String> {
    let Some(mtm) = MainThreadMarker::new() else {
        return Vec::new();
    };

    let panel = NSOpenPanel::openPanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));
    panel.setCanChooseFiles(false);
    panel.setCanChooseDirectories(true);
    panel.setAllowsMultipleSelection(multi_select);

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if panel.runModal() != NSModalResponseOK {
        return Vec::new();
    }

    let mut paths = Vec::new();

    let urls = panel.URLs();

    {
        for url in urls.iter() {
            if let Some(path) = url.path() {
                paths.push(path.to_string());
            }
        }
    }

    paths
}

pub fn show_save_file(
    title: &str,
    default_path: &str,
    filters: &[*const c_char],
) -> Option<String> {
    let mtm = MainThreadMarker::new()?;

    let panel = NSSavePanel::savePanel(mtm);
    panel.setTitle(Some(&NSString::from_str(title)));

    if !default_path.is_empty() {
        let url = NSURL::fileURLWithPath(&NSString::from_str(default_path));
        panel.setDirectoryURL(Some(&url));
    }

    if let Some(types) = file_types(filters) {
        #[allow(deprecated)]
        panel.setAllowedFileTypes(Some(&types));
    }

    if panel.runModal() != NSModalResponseOK {
        return None;
    }

    panel
        .URL()
        .and_then(|url| url.path())
        .map(|path| path.to_string())
}

/// The answer values are the ones in Photino's header: Cancel is -1, Ok counts up from zero.
pub fn show_message(title: &str, text: &str, buttons: c_int, icon: c_int) -> c_int {
    let Some(mtm) = MainThreadMarker::new() else {
        return -1;
    };

    let alert = NSAlert::new(mtm);
    alert.setMessageText(&NSString::from_str(title));
    alert.setInformativeText(&NSString::from_str(text));

    let (labels, ok_index): (&[&str], c_int) = match buttons {
        1 => (&["OK", "Cancel"], 0),
        2 => (&["Yes", "No"], 1),
        3 => (&["Yes", "No", "Cancel"], 1),
        4 => (&["Retry", "Cancel"], 4),
        5 => (&["Abort", "Retry", "Ignore"], 3),
        _ => (&["OK"], 0),
    };

    for label in labels {
        alert.addButtonWithTitle(&NSString::from_str(label));
    }

    alert.setAlertStyle(match icon {
        1 => NSAlertStyle::Warning,
        2 => NSAlertStyle::Critical,
        3 => NSAlertStyle::Informational,
        _ => NSAlertStyle::Informational,
    });

    let answer: NSModalResponse = alert.runModal();

    if answer == NSAlertFirstButtonReturn {
        ok_index
    } else if answer == NSAlertSecondButtonReturn {
        match buttons {
            2 | 3 => 2,
            4 => 4,
            5 => 5,
            _ => -1,
        }
    } else {
        -1
    }
}
