//! The texts this crate says to an agent, each a file under `prompts/` at the workspace's
//! root that is compiled in.
//!
//! [`text!`] gives the file at a path below `prompts/` as a `&'static str`, without the line
//! break the file ends in, and can stand where a constant is expected. A path that names no
//! file does not compile.

/// The text of the file at `$path` below `prompts/`, without the line break it ends in.
macro_rules! text {
    ($path:literal) => {
        include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../prompts/",
            $path
        ))
        .trim_ascii_end()
    };
}
pub(crate) use text;
