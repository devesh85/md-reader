//! The files shown most recently. macOS keeps the list with the app's settings.

use std::path::{Path, PathBuf};

use objc2::rc::Retained;
use objc2_foundation::{NSArray, NSString, NSUserDefaults, ns_string};

const MOST: usize = 10;

/// The list, newest first, without files that are gone.
pub fn files() -> Vec<PathBuf> {
    let mut files = all();
    files.retain(|file| file.is_file());
    files
}

/// Puts a file at the top of the list.
pub fn add(file: &Path) {
    let mut files = all();
    files.retain(|known| known != file);
    files.insert(0, file.to_owned());
    files.truncate(MOST);
    let files: Vec<Retained<NSString>> = files
        .iter()
        .map(|file| NSString::from_str(&file.to_string_lossy()))
        .collect();
    // SAFETY: settings may hold a list of strings.
    unsafe {
        NSUserDefaults::standardUserDefaults()
            .setObject_forKey(Some(&NSArray::from_retained_slice(&files)), key());
    }
}

pub fn clear() {
    NSUserDefaults::standardUserDefaults().removeObjectForKey(key());
}

/// Read anew each time: another window of the app may have added to it.
fn all() -> Vec<PathBuf> {
    let files = NSUserDefaults::standardUserDefaults().stringArrayForKey(key());
    files.map_or(Vec::new(), |files| {
        files.iter().map(|file| file.to_string().into()).collect()
    })
}

fn key() -> &'static NSString {
    ns_string!("RecentFiles")
}
