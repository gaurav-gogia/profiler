//! Sizes of files and directories that the user declared as inputs or outputs of a program.
mod declare;
mod derive;
mod expand;
mod scan;
#[cfg(unix)]
#[path = "unix.rs"]
mod system;
#[cfg(windows)]
#[path = "windows.rs"]
mod system;

pub use declare::{Argument, Declared, Role, argument, declare, is_name};
pub use derive::{PathSizes, input_key, metrics, warnings};
pub use expand::{Replacement, expand, replacements};
pub use scan::{Kind, Size, State, scan};
