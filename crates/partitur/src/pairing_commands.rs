//! `partitur pair`, `paired` and `unpair`: what the user types on a host to let a laptop in, to see
//! which are and to remove one.
//!
//! All three work on the files of [`HostFiles`] below the data folder, which a running
//! `partitur serve` follows, and write what they have to say to the given output.
//!
//! [`pair`] offers a new code, which takes the place of the one before, and prints it. It refuses
//! while no `serve` runs, since nobody could use the code then. The offer is on the disk before the
//! code is shown. Nothing but the output ever holds the code.
//!
//! [`paired`] prints one name per line, ordered by name, character by character. [`unpair`] removes
//! the laptop of a name, also beside the damaged file of another one. Both work also while no `serve`
//! runs, and fail when the file of a laptop cannot be read, with the error that names it.

use std::io::Write;
use std::path::Path;
use std::time::SystemTime;

use anyhow::{Context, bail};
use partitur_remote::{LaptopName, PairingCode, PairingOffer};

use crate::pairings::HostFiles;

/// Offers a new code to the `serve` that runs on `data_dir` and writes it to `out`.
///
/// # Errors
///
/// Fails when no `serve` runs there, when no code can be made, when the offer cannot be written and
/// when `out` cannot be written to.
pub(crate) fn pair(data_dir: &Path, out: &mut impl Write) -> anyhow::Result<()> {
    let files = HostFiles::under(data_dir);
    // It may end right after it was asked. The offer then ends unused after its ten minutes.
    if !files.is_served()? {
        bail!("partitur serve does not run here; start it first");
    }
    let code = PairingCode::generate()?;
    files.set_offer(&PairingOffer::starting(code.clone(), SystemTime::now()))?;
    writeln!(
        out,
        "Pairing code: {code}\nIt works once and for 10 minutes. Enter it in Partitur on the other \
         computer."
    )
    .and_then(|()| out.flush())
    .context("failed to show the pairing code")
}

/// Writes to `out` the names of the laptops that are paired on `data_dir`.
///
/// # Errors
///
/// Fails when a paired laptop cannot be read and when `out` cannot be written to.
pub(crate) fn paired(data_dir: &Path, out: &mut impl Write) -> anyhow::Result<()> {
    let laptops = HostFiles::under(data_dir).laptops()?;
    if laptops.is_empty() {
        writeln!(out, "No computer is paired.")?;
    }
    for laptop in laptops {
        writeln!(out, "{}", laptop.name)?;
    }
    Ok(out.flush()?)
}

/// Removes the laptop called `name` from those paired on `data_dir`, and says so to `out`.
///
/// # Errors
///
/// Fails when no laptop has that name, when it cannot be removed and when `out` cannot be written to.
/// When the file of a laptop cannot be read, it fails with that after the removal.
pub(crate) fn unpair(
    data_dir: &Path,
    name: &LaptopName,
    out: &mut impl Write,
) -> anyhow::Result<()> {
    let forgotten = HostFiles::under(data_dir).forget(name)?;
    if forgotten.found {
        let agents = "If it was connected, its agents here are ending.";
        writeln!(out, "{name} is not paired any more. {agents}")?;
        out.flush()?;
    }
    match forgotten.unread {
        Some(error) => Err(error.into()),
        None if forgotten.found => Ok(()),
        None => bail!("no computer named \"{name}\" is paired"),
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::io;

    use super::*;

    /// An output that notes whether the code was offered when it was first written to.
    struct Watching {
        files: HostFiles,
        offered_first: Option<bool>,
        said: Vec<u8>,
    }

    impl Write for Watching {
        fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
            let offered = self.files.offer().unwrap().is_some();
            self.offered_first.get_or_insert(offered);
            self.said.write(bytes)
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_code_is_offered_before_it_is_shown() {
        let data_dir = tempfile::tempdir().unwrap();
        let _serving = HostFiles::under(data_dir.path()).lock().unwrap();
        let mut out = Watching {
            files: HostFiles::under(data_dir.path()),
            offered_first: None,
            said: Vec::new(),
        };

        pair(data_dir.path(), &mut out).unwrap();

        assert_eq!(out.offered_first, Some(true));
        let offered = out.files.offer().unwrap().unwrap().code;
        let said = String::from_utf8(out.said).unwrap();
        assert!(said.starts_with(&format!("Pairing code: {offered}\n")));
    }
}
