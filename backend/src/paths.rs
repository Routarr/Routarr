//! Folders as an Arr writes them, on Linux, on Windows or on a Mac.
//!
//! A path is the Unix one a container or a Mac sees (`/data/movies/`) or a Windows drive or
//! share (`D:\Media\Movies\`, `\\nas\films`). An Arr closes a root folder with its separator, a
//! person types either separator on Windows, and Windows ignores case, so every comparison of
//! two folders goes through [`key`], or the `path` collation in SQL. A Mac also ignores case
//! and the Unicode form of a name, which its path's shape does not tell: [`key_on`] knows the
//! Arr's system, and a folder typed for an Arr on a Mac is stored [`respelled`] before SQL
//! compares it.

use std::cmp::Ordering;

use unicode_normalization::UnicodeNormalization;

/// The name SQLite knows [`collate`] by: `a = b COLLATE path`.
pub const COLLATION: &str = "path";

/// Whether `path` is written the Windows way: a drive letter and a colon, or
/// a share opening with two backslashes.
pub fn is_windows(path: &str) -> bool {
    let path = path.trim();
    let bytes = path.as_bytes();
    let drive = bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':';
    drive || path.starts_with("\\\\")
}

/// Whether `path` names a folder from the root of its system: `/…` on Linux,
/// `X:\…` or `\\server\share…` on Windows. `D:movies`, relative to the
/// current folder of a drive, and a share with no share name are not.
pub fn is_absolute(path: &str) -> bool {
    let path = path.trim();
    if let Some(share) = path.strip_prefix("\\\\") {
        let mut parts = share.split(['\\', '/']).filter(|part| !part.is_empty());
        return parts.next().is_some() && parts.next().is_some();
    }
    if is_windows(path) {
        return matches!(path.as_bytes().get(2), Some(b'\\' | b'/'));
    }
    path.starts_with('/')
}

/// `path` without the separators that close it, a root keeping the one it
/// needs (`/`, `D:\`), and a Windows path written with backslashes alone:
/// how Routarr stores a folder it is given.
pub fn trimmed(path: &str) -> String {
    let path = path.trim();
    if !is_windows(path) {
        let rest = path.trim_end_matches('/');
        return if rest.is_empty() && path.starts_with('/') { "/".into() } else { rest.into() };
    }
    let unified = path.replace('/', "\\");
    let rest = unified.trim_end_matches('\\');
    // A Windows path opens with `X:` or `\\`, so two characters left are a drive alone.
    if rest.len() == 2 { format!("{rest}\\") } else { rest.to_string() }
}

/// Whether `path` names its folder plainly: no `.` or `..` segment, which
/// names another folder than its letters read (`/data/movies/../tv` is
/// `/data/tv`), and no empty one, which names the folder of a shorter
/// spelling that no comparison here takes it for.
pub fn is_plain(path: &str) -> bool {
    let path = trimmed(path);
    let windows = is_windows(&path);
    let separators: &[char] = if windows { &['\\', '/'] } else { &['/'] };
    let rest = path.strip_prefix("\\\\").unwrap_or(&path).trim_end_matches(separators);
    rest.split(separators)
        .enumerate()
        .all(|(at, segment)| !matches!(segment, "." | "..") && (at == 0 || !segment.is_empty()))
}

/// Whether a segment of `path` is `.` or `..`.
fn climbs(path: &str) -> bool {
    let separators: &[char] = if is_windows(path) { &['\\', '/'] } else { &['/'] };
    path.split(separators).any(|segment| matches!(segment, "." | ".."))
}

/// What two writings of one folder share: [`trimmed`], and a Windows path
/// lowered, as Windows reads names whatever their case.
pub fn key(path: &str) -> String {
    let path = trimmed(path);
    if is_windows(&path) { path.to_lowercase() } else { path }
}

/// Whether `a` and `b` name the same folder.
pub fn same(a: &str, b: &str) -> bool {
    same_on(a, b, Folding::Exact)
}

/// Whether `path` is `folder` or lies under it, compared by name: a folder
/// does not hold a sibling that shares its letters (`/data/movies` against
/// `/data/movies-4k`), and a Linux folder holds no Windows path.
pub fn within(path: &str, folder: &str) -> bool {
    within_on(path, folder, Folding::Exact)
}

/// How the system an Arr runs on tells two folder names apart. A Windows path ignores case
/// on every one.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Folding {
    /// Letter for letter, as Linux reads a name.
    #[default]
    Exact,
    /// Whatever its case and Unicode form, as a Mac reads a name.
    Mac,
}

impl Folding {
    /// The folding of an Arr that says whether it runs on a Mac.
    pub fn of(on_mac: bool) -> Self {
        if on_mac { Self::Mac } else { Self::Exact }
    }
}

/// [`key`] on the Arr's system: a Mac's path lowered and composed as well.
pub fn key_on(path: &str, folding: Folding) -> String {
    let key = key(path);
    match folding {
        Folding::Mac if !is_windows(&key) => key.to_lowercase().nfc().collect(),
        _ => key,
    }
}

/// [`same`] on the Arr's system.
pub fn same_on(a: &str, b: &str, folding: Folding) -> bool {
    key_on(a, folding) == key_on(b, folding)
}

/// [`within`] on the Arr's system.
pub fn within_on(path: &str, folder: &str, folding: Folding) -> bool {
    if is_windows(path) != is_windows(folder) || climbs(path) || climbs(folder) {
        return false;
    }
    let (path, folder) = (key_on(path, folding), key_on(folder, folding));
    let separator = if is_windows(&folder) { '\\' } else { '/' };
    path == folder
        || path
            .strip_prefix(folder.as_str())
            .is_some_and(|rest| folder.ends_with(separator) || rest.starts_with(separator))
}

/// `typed` as the Arr spells it: the folder of `known` it names, or the deepest one holding it
/// followed by the rest of `typed`, which stays [`trimmed`] as typed when none does. SQL then
/// finds the folder whatever case a Mac's was typed in.
pub fn respelled(typed: &str, known: &[String], folding: Folding) -> String {
    let typed = trimmed(typed);
    let deepest = known
        .iter()
        .filter(|folder| within_on(&typed, folder, folding))
        .max_by_key(|folder| key_on(folder, folding).len());
    let Some(folder) = deepest else {
        return typed;
    };
    let separator = if is_windows(&typed) { "\\" } else { "/" };
    let folder = trimmed(folder);
    let base = folder.trim_end_matches(separator);
    let depth = base.split(separator).count();
    let rest: Vec<&str> = typed.split(separator).skip(depth).collect();
    if rest.is_empty() { folder } else { format!("{base}{separator}{}", rest.join(separator)) }
}

/// The `path` collation: two folders compare as their [`key`]s do.
pub fn collate(a: &str, b: &str) -> Ordering {
    key(a).cmp(&key(b))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_starting_with_dots_is_no_step_out_of_its_folder() {
        assert!(within("/data/movies/..anime", "/data/movies"), "a name may start with dots");
    }

    #[test]
    fn a_plain_path_has_no_dot_and_no_empty_segment() {
        for plain in
            ["/", "/data/movies/", "D:\\", "D:\\Media\\4K", "\\\\nas\\films", "/data/.hidden"]
        {
            assert!(is_plain(plain), "{plain}");
        }
        for not in ["/data/movies/../tv", "/data/./movies", "/data//movies", "D:\\Media\\..\\TV"] {
            assert!(!is_plain(not), "{not}");
        }
    }

    #[test]
    fn a_folder_loses_its_closing_separator_and_a_root_keeps_its_own() {
        assert_eq!(trimmed("/"), "/");
        assert_eq!(trimmed("D:\\"), "D:\\");
        assert_eq!(trimmed("D:/"), "D:\\");
        assert_eq!(trimmed("  /movies/  "), "/movies");
    }

    #[test]
    fn windows_reads_a_name_whatever_its_case_and_either_separator() {
        assert_eq!(trimmed("d:/media/movies/"), "d:\\media\\movies");
        assert_eq!(key("D:\\Média\\Ünïcode"), "d:\\média\\ünïcode");
        assert!(within("d:\\media\\movies\\anime\\films", "D:\\Media\\Movies\\Anime\\"));
    }

    #[test]
    fn linux_keeps_the_case_and_the_backslash_of_a_name() {
        assert!(!same("/movies/a\\b", "/movies/a/b"));
        assert!(!is_windows("/mnt/d:/x"));
    }

    #[test]
    fn a_root_holds_everything_and_one_system_nothing_of_the_other() {
        assert!(within("/anything", "/"));
        assert!(within("D:\\Media", "D:\\"));
        assert!(!within("D:\\movies", "/movies"));
        assert!(!within("/movies", "D:\\"));
    }

    #[test]
    fn only_a_path_from_the_root_of_its_system_is_absolute() {
        for absolute in ["/movies", "/", "D:\\Movies", "d:/movies", "D:\\", "\\\\nas\\films"] {
            assert!(is_absolute(absolute), "{absolute}");
        }
        for relative in ["movies", "movies\\4k", "D:movies", "D:", "\\\\nas", "\\\\", ""] {
            assert!(!is_absolute(relative), "{relative}");
        }
    }

    #[test]
    fn a_mac_reads_a_name_whatever_its_case_and_unicode_form() {
        let (composed, decomposed) = ("/Volumes/Médias/Films", "/volumes/me\u{301}dias/films/");
        assert!(same_on(composed, decomposed, Folding::Mac));
        assert!(!same_on(composed, decomposed, Folding::Exact), "Linux tells them apart");
        assert!(within_on("/volumes/médias/films/4k", composed, Folding::Mac));
        assert!(!within_on("/volumes/médias/films-4k", composed, Folding::Mac));
        assert!(!within_on("D:\\Médias", composed, Folding::Mac));
    }

    #[test]
    fn a_typed_folder_takes_the_spelling_of_the_arr_folder_holding_it() {
        let mac = ["/Volumes".to_string(), "/Volumes/Media/".to_string(), "/".to_string()];
        assert_eq!(respelled("/volumes/media/4k/", &mac, Folding::Mac), "/Volumes/Media/4k");
        assert_eq!(respelled("/volumes/MEDIA", &mac, Folding::Mac), "/Volumes/Media");
        assert_eq!(respelled("/private/x", &mac, Folding::Mac), "/private/x");
        assert_eq!(respelled("/volumes/media/4k", &mac, Folding::Exact), "/volumes/media/4k");

        let windows = ["D:\\Media\\".to_string(), "E:\\".to_string(), "\\\\nas\\films".to_string()];
        assert_eq!(respelled("d:/media/4k/", &windows, Folding::Exact), "D:\\Media\\4k");
        assert_eq!(respelled("e:\\x\\y", &windows, Folding::Exact), "E:\\x\\y");
        assert_eq!(respelled("\\\\NAS\\Films\\4k", &windows, Folding::Exact), "\\\\nas\\films\\4k");
    }

    #[test]
    fn the_collation_orders_folders_by_their_key() {
        assert_eq!(collate("D:\\Movies\\", "d:/movies"), Ordering::Equal);
        assert_eq!(collate("/a", "/b"), Ordering::Less);
    }
}
