use std::{
    env, io,
    path::{Path, PathBuf},
};

pub(super) fn path() -> io::Result<PathBuf> {
    select(
        env::var_os("GATEKIT_VALIDATOR").map(PathBuf::from),
        &Path::new(env!("CARGO_MANIFEST_DIR")).join("../../bg3gk-new"),
        Path::is_file,
    )
}

pub(super) fn select(
    configured: Option<PathBuf>,
    sdk: &Path,
    exists: impl Fn(&Path) -> bool,
) -> io::Result<PathBuf> {
    if let Some(path) = configured {
        if !path.is_absolute() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("GATEKIT_VALIDATOR must be an absolute path. Got {path:?}"),
            ));
        }
        if !exists(&path) {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                format!(
                    "Cannot find the validator file specified by GATEKIT_VALIDATOR at {path:?}"
                ),
            ));
        }
        return Ok(path);
    }
    // Passing an executable name to Command would also search the current directory.
    [
        "gatekit-validate.exe",
        "target/release/gatekit-validate.exe",
    ]
    .into_iter()
    .map(|file| sdk.join(file))
    .find(|path| exists(path))
    .ok_or_else(|| {
        io::Error::other(format!(
            "No validator in {sdk:?} or its target/release directory. Set GATEKIT_VALIDATOR."
        ))
    })
}
