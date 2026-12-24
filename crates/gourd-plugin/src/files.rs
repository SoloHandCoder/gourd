//! Files in `plugins/<name>/`.
use crate::Result;
use crate::rt::{io, io_as};
use gourd_plugin_types::{FileInfo, Io};

/// The text in a file of the plugin's own folder, `plugins/<name>/`. Names look like `"notes.txt"` or `"scripts/shop.sk"`.
///
/// Plugins can use all files in their own folder and none outside of it. One file can have up to 32 MB. For values, [`save`]
/// is easier.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() -> Result {
/// for file in list_files("scripts").iter().filter(|f| f.path.ends_with(".sk")) {
///     let script = read_file(&file.path)?;
///     log!("{} has {} lines", file.path, script.lines().count());
/// }
/// # Ok(()) }
/// ```
/// [`save`]: crate::save
pub fn read_file(name: &str) -> Result<String> {
    String::from_utf8(read_bytes(name)?).map_err(|_| format!("{name} is not a text file (UTF-8)").into())
}
/// Same for files that aren't text.
pub fn read_bytes(name: &str) -> Result<Vec<u8>> {
    Ok(io(&Io::ReadFile(name))?)
}
/// Writes text or bytes to a file. Folders are made when needed. What was there is replaced in one step, so a crash never
/// leaves half a file.
/// ```no_run
/// # use gourd_plugin::*;
/// # fn f() -> Result {
/// write_file("top.txt", "1. Alex\n2. Steve\n")?;
/// # Ok(()) }
/// ```
/// Large files are better written in a [worker](crate::start_worker), so that the game doesn't wait for the disk.
pub fn write_file(name: &str, content: impl AsRef<[u8]>) -> Result {
    Ok(io(&Io::WriteFile(name, content.as_ref())).map(drop)?)
}
/// Adds to the end of a file, or starts a new one.
pub fn append_file(name: &str, content: impl AsRef<[u8]>) -> Result {
    Ok(io(&Io::AppendFile(name, content.as_ref())).map(drop)?)
}
/// Returns whether there was a file.
pub fn delete_file(name: &str) -> Result<bool> {
    Ok(io(&Io::DeleteFile(name))? == [1])
}
/// All files in a folder and in the folders below it, sorted by name; `""` lists everything. Empty if there is no such folder.
#[track_caller]
pub fn list_files(folder: &str) -> Vec<FileInfo> {
    match io_as(&Io::ListFiles(folder)) {
        Ok(v) => v,
        Err(e) => {
            crate::rt::mistake(&e);
            vec![]
        }
    }
}
pub fn file_exists(name: &str) -> bool {
    let folder = name.rsplit_once('/').map_or("", |f| f.0);
    io_as::<Vec<FileInfo>>(&Io::ListFiles(folder)).is_ok_and(|l| l.iter().any(|f| f.path == name))
}
