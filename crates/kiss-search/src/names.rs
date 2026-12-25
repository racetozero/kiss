//! The names of a directory in one buffer. A tree has more than a hundred thousand of them, and one
//! thread frees what another one made.

use std::ffi::OsStr;

#[cfg(unix)]
#[derive(Default)]
pub(crate) struct Names {
    text: Vec<u8>,
    ends: Vec<u32>,
}

#[cfg(unix)]
impl Names {
    pub fn len(&self) -> usize {
        self.ends.len()
    }

    pub fn push(&mut self, name: &OsStr) {
        self.text.extend_from_slice(name.as_encoded_bytes());
        self.ends.push(
            u32::try_from(self.text.len()).expect("the names of a directory are below 4 GiB"),
        );
    }

    pub fn get(&self, at: usize) -> &OsStr {
        let start = at.checked_sub(1).map_or(0, |before| self.ends[before]);
        std::os::unix::ffi::OsStrExt::from_bytes(&self.text[start as usize..self.ends[at] as usize])
    }
}

/// Safe code cannot cut a name out of a buffer here.
#[cfg(not(unix))]
#[derive(Default)]
pub(crate) struct Names(Vec<std::ffi::OsString>);

#[cfg(not(unix))]
impl Names {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    pub fn push(&mut self, name: &OsStr) {
        self.0.push(name.to_owned());
    }

    pub fn get(&self, at: usize) -> &OsStr {
        &self.0[at]
    }
}
