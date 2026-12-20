//! A dashboard's data: one SQLite file each, collections of JSON records.

use std::path::PathBuf;

/// A dashboard's file. Made when something is first written.
#[derive(Clone, Debug)]
pub struct Store {
    pub path: PathBuf,
}
