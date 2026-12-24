//! The size Roblox opens its window with.
//!
//! Roblox keeps one size for all accounts in `GlobalBasicSettings_<n>.xml` and
//! saves it again whenever a client closes, so one big window makes the next
//! ones open big too. Writing the size right before every launch prevents that.

use std::io::{Error, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

/// Launches can overlap; one at a time changes the file.
static WRITING: Mutex<()> = Mutex::new(());

/// Make the next Roblox window open at this size. When that isn't possible it
/// is only logged: the launch goes on.
pub fn apply(width: u32, height: u32) {
    let Some(local) = std::env::var_os("LOCALAPPDATA") else { return };
    match write(&Path::new(&local).join("Roblox"), width, height) {
        Ok(()) => log::info!("Roblox window size set to {}x{}", width, height),
        Err(e) => log::warn!("Could not set the Roblox window size: {}", e),
    }
}

fn write(dir: &Path, width: u32, height: u32) -> std::io::Result<()> {
    let _guard = WRITING.lock().unwrap_or_else(|e| e.into_inner());
    let files: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|entry| entry.path())
        .filter(|path| path.file_name().and_then(|n| n.to_str()).is_some_and(is_client_file))
        .collect();
    if files.is_empty() {
        return Err(Error::new(ErrorKind::NotFound, "Roblox has not saved its settings yet"));
    }
    for file in files {
        // A closing client may be saving the file right now.
        let mut tries = 1;
        while let Err(e) = write_file(&file, width, height) {
            if tries == 3 {
                return Err(e);
            }
            tries += 1;
            std::thread::sleep(Duration::from_millis(100));
        }
    }
    Ok(())
}

/// `GlobalBasicSettings_13.xml`, but not a name with more after the number:
/// those belong to other Roblox programs, such as Studio.
fn is_client_file(name: &str) -> bool {
    name.strip_prefix("GlobalBasicSettings_")
        .and_then(|rest| rest.strip_suffix(".xml"))
        .is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

fn write_file(path: &Path, width: u32, height: u32) -> std::io::Result<()> {
    let old = std::fs::read_to_string(path)?;
    let new = with_size(&old, width, height)
        .ok_or_else(|| Error::new(ErrorKind::InvalidData, "unexpected content in Roblox's settings file"))?;
    if new == old {
        return Ok(());
    }
    // Write to a temp file first, so Roblox never reads half a file.
    let tmp = path.with_extension("xml.ram-tmp");
    std::fs::write(&tmp, new)
        .and_then(|()| std::fs::rename(&tmp, path))
        .inspect_err(|_| {
            let _ = std::fs::remove_file(&tmp);
        })
}

/// The same settings with this window size, not maximized and not fullscreen.
/// None when the file is incomplete or not what Roblox normally writes.
fn with_size(xml: &str, width: u32, height: u32) -> Option<String> {
    if !xml.trim_end().ends_with("</roblox>") {
        return None; // still being written
    }
    let xml = set(xml, r#"<bool name="Fullscreen">"#, "</bool>", "false")?;
    let xml = set(&xml, r#"<bool name="StartMaximized">"#, "</bool>", "false")?;
    let start = xml.find(r#"<Vector2 name="StartScreenSize">"#)?;
    let end = start + xml[start..].find("</Vector2>")?;
    let size = set(&xml[start..end], "<X>", "</X>", &width.to_string())?;
    let size = set(&size, "<Y>", "</Y>", &height.to_string())?;
    Some(format!("{}{}{}", &xml[..start], size, &xml[end..]))
}

/// Replace the text between `open` and `close`.
fn set(xml: &str, open: &str, close: &str, value: &str) -> Option<String> {
    let start = xml.find(open)? + open.len();
    let end = start + xml[start..].find('<')?;
    xml[end..].starts_with(close).then(|| format!("{}{}{}", &xml[..start], value, &xml[end..]))
}

#[cfg(test)]
mod tests {
    use super::*;

    const FILE: &str = "GlobalBasicSettings_13.xml";
    const STUDIO: &str = "GlobalBasicSettings_13_Studio.xml";

    /// The parts of a real file around the values, laid out as Roblox does.
    fn sample(fullscreen: bool, maximized: bool, x: &str, y: &str) -> String {
        let lines = [
            r#"<roblox version="4">"#.to_string(),
            "\t<Item class=\"UserGameSettings\">\n\t\t<Properties>".to_string(),
            format!("\t\t\t<bool name=\"Fullscreen\">{fullscreen}</bool>"),
            "\t\t\t<string name=\"Name\">Game Settings \u{e9}</string>".to_string(),
            format!("\t\t\t<bool name=\"StartMaximized\">{maximized}</bool>"),
            "\t\t\t<Vector2 name=\"StartScreenPosition\">\n\t\t\t\t<X>994</X>\n\t\t\t\t<Y>388</Y>\n\t\t\t</Vector2>".to_string(),
            format!("\t\t\t<Vector2 name=\"StartScreenSize\">\n\t\t\t\t<X>{x}</X>\n\t\t\t\t<Y>{y}</Y>\n\t\t\t</Vector2>"),
            "\t\t</Properties>\n\t</Item>\n</roblox>".to_string(),
        ];
        lines.join("\n")
    }

    /// A folder standing in for %LOCALAPPDATA%\Roblox.
    struct Dir(PathBuf);

    impl Dir {
        fn new() -> Self {
            let dir = std::env::temp_dir().join(format!("ram-window-{}", uuid::Uuid::new_v4()));
            std::fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }

        fn put(&self, name: &str, text: &str) {
            std::fs::write(self.0.join(name), text).unwrap();
        }

        fn get(&self, name: &str) -> String {
            std::fs::read_to_string(self.0.join(name)).unwrap()
        }

        fn count(&self) -> usize {
            std::fs::read_dir(&self.0).unwrap().count()
        }
    }

    impl Drop for Dir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn only_the_window_values_change() {
        let want = sample(false, false, "816", "638");
        assert_eq!(with_size(&sample(true, true, "1920", "1017"), 816, 638), Some(want.clone()));
        assert_eq!(with_size(&want, 816, 638), Some(want.clone()), "already right");
        let crlf = |text: String| text.replace('\n', "\r\n");
        assert_eq!(with_size(&crlf(sample(true, false, "1", "2")), 816, 638), Some(crlf(want)));
    }

    #[test]
    fn odd_files_are_left_alone() {
        let good = sample(false, true, "1920", "1017");
        let half = &good[..good.len() - 12];
        let no_size = good.replace("StartScreenSize", "Other");
        let nested = good.replace("<X>1920</X>", "<X><b/></X>");
        for odd in ["", "not xml", half, no_size.as_str(), nested.as_str()] {
            let dir = Dir::new();
            dir.put(FILE, odd);
            assert!(write(&dir.0, 816, 638).is_err());
            assert_eq!((dir.get(FILE).as_str(), dir.count()), (odd, 1));
        }
    }

    #[test]
    fn every_launch_gets_the_size_after_a_client_saved_its_own() {
        let dir = Dir::new();
        dir.put(STUDIO, &sample(true, true, "5", "5"));
        for _ in 0..3 {
            dir.put(FILE, &sample(false, true, "1920", "1017")); // a big window closed
            write(&dir.0, 1024, 768).unwrap();
            assert_eq!(dir.get(FILE), sample(false, false, "1024", "768"));
        }
        assert_eq!(dir.get(STUDIO), sample(true, true, "5", "5"));
        assert_eq!(dir.count(), 2, "no temp file stays behind");
    }

    #[test]
    fn a_missing_file_or_folder_is_only_an_error() {
        let dir = Dir::new();
        assert!(write(&dir.0, 816, 638).is_err());
        assert!(write(&dir.0.join("gone"), 816, 638).is_err());
        assert_eq!(dir.count(), 0);
    }

    #[cfg(windows)]
    #[test]
    fn a_locked_file_is_left_alone_and_a_short_lock_is_waited_out() {
        use std::os::windows::fs::OpenOptionsExt;
        const FILE_SHARE_READ: u32 = 1;
        let dir = Dir::new();
        let big = sample(false, true, "1920", "1017");
        dir.put(FILE, &big);
        let lock = || std::fs::OpenOptions::new().read(true).share_mode(FILE_SHARE_READ).open(dir.0.join(FILE)).unwrap();

        let held = lock();
        assert!(write(&dir.0, 816, 638).is_err());
        assert_eq!((dir.get(FILE), dir.count()), (big, 1));
        drop(held);

        let held = lock();
        let release = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(50));
            drop(held);
        });
        write(&dir.0, 816, 638).unwrap();
        release.join().unwrap();
        assert_eq!(dir.get(FILE), sample(false, false, "816", "638"));
    }
}
