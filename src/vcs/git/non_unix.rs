//! What `--diff` needs from the file system on platforms without Unix names and modes.

use std::ffi::{OsStr, OsString};

pub(crate) fn bytes_to_os_string(bytes: &[u8]) -> OsString {
    OsString::from(String::from_utf8_lossy(bytes).into_owned())
}

pub(crate) fn os_str_to_bytes(s: &OsStr) -> Vec<u8> {
    s.to_string_lossy().as_bytes().to_vec()
}

pub(crate) fn is_executable(_meta: &std::fs::Metadata) -> bool {
    false
}
