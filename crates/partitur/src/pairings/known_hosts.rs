//! The file with the hosts this computer was paired with, `remote/hosts.json` below the data folder:
//! the certificate of each by its name. Which hosts there are and where they are reached is not in
//! it but in `config.toml`. A host that only one of the two knows is not used.
//!
//! It is one file for all hosts, as only the window changes it. It is made with the first pairing,
//! and follows the rules of the [files of the pairings](super): only the user can read it, and one
//! that is damaged is named and stays as it is.

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use base64::Engine as _;
use partitur_core::HostId;
use partitur_remote::{Certificate, ClientName, Identity, KnownHosts, RecordsError};

use super::{BASE64, CLIENT, Folder, PairingsError, certificate, load, save};

const HOSTS: &str = "hosts.json";

/// The hosts this computer was paired with and the identity it has for them, kept in files.
#[derive(Debug)]
pub struct KnownHostsFile {
    folder: Folder,
}

/// The certificates in base64 by the names of their hosts, as the file has them.
type Certificates = BTreeMap<HostId, String>;

impl KnownHostsFile {
    /// The files below `data_dir`. Nothing is read or made yet.
    #[must_use]
    pub fn under(data_dir: &Path) -> Self {
        let folder = Folder::new(data_dir.join(CLIENT));
        Self { folder }
    }

    fn file(&self) -> PathBuf {
        self.folder.file(HOSTS)
    }

    fn certificates(&self) -> Result<Certificates, PairingsError> {
        // Every one is looked at, so that a damaged file is not taken for a whole one.
        let whole = |hosts: Certificates| {
            for text in hosts.values() {
                certificate(text)?;
            }
            Ok(hosts)
        };
        Ok(load(&self.file(), whole)?.unwrap_or_default())
    }

    /// Writes the certificates as `change` leaves them, unless it says that it changed nothing.
    fn change(&self, change: impl FnOnce(&mut Certificates) -> bool) -> Result<(), PairingsError> {
        let _turn = self.folder.turn()?;
        let mut hosts = self.certificates()?;
        if change(&mut hosts) {
            save(&self.file(), &hosts)?;
        }
        Ok(())
    }
}

impl KnownHosts for KnownHostsFile {
    fn identity(&self) -> Result<Arc<Identity>, RecordsError> {
        let identity = self.folder.identity().map_err(RecordsError::new)?;
        Ok(Arc::new(identity))
    }

    fn client(&self) -> ClientName {
        client_name(gethostname::gethostname())
    }

    fn certificate(&self, host: &HostId) -> Result<Option<Certificate>, RecordsError> {
        let hosts = self.certificates().map_err(RecordsError::new)?;
        let known = hosts.get(host).map(|text| certificate(text)).transpose();
        // Each was read before, so this one can be.
        known.map_err(RecordsError::new)
    }

    fn remember(&self, host: &HostId, certificate: &Certificate) -> Result<(), RecordsError> {
        let certificate = BASE64.encode(certificate.as_der());
        let kept = self.change(|hosts| {
            hosts.insert(host.clone(), certificate);
            true
        });
        kept.map_err(RecordsError::new)
    }

    fn forget(&self, host: &HostId) -> Result<(), RecordsError> {
        let forgotten = self.change(|hosts| hosts.remove(host).is_some());
        forgotten.map_err(RecordsError::new)
    }
}

/// `host_name`, or what a computer is called whose host name can be none.
fn client_name(host_name: OsString) -> ClientName {
    let name = host_name.into_string().ok();
    name.and_then(|name| name.parse().ok()).unwrap_or_default()
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used)]

    use std::error::Error;
    use std::fs;

    use partitur_core::testing::host;
    use tempfile::TempDir;

    use super::*;

    fn known(data_dir: &TempDir) -> KnownHostsFile {
        KnownHostsFile::under(data_dir.path())
    }

    fn new_certificate() -> Certificate {
        Identity::generate().unwrap().certificate().clone()
    }

    #[test]
    fn certificates_survive_a_restart() {
        let dir = tempfile::tempdir().unwrap();
        let (the_host, server, other) = (new_certificate(), new_certificate(), new_certificate());
        known(&dir).remember(&host("host"), &other).unwrap();
        known(&dir).remember(&host("host"), &the_host).unwrap();
        known(&dir).remember(&host("server"), &server).unwrap();
        let identity = known(&dir).identity().unwrap();

        let again = known(&dir);

        assert!(again.certificate(&host("host")).unwrap() == Some(the_host));
        assert!(again.certificate(&host("server")).unwrap() == Some(server.clone()));
        assert!(again.certificate(&host("none")).unwrap().is_none());
        assert!(again.identity().unwrap().certificate() == identity.certificate());

        again.forget(&host("host")).unwrap();
        assert!(known(&dir).certificate(&host("host")).unwrap().is_none());
        assert!(known(&dir).certificate(&host("server")).unwrap() == Some(server));
    }

    #[cfg(unix)]
    #[test]
    fn only_the_user_can_read_the_file() {
        use std::os::unix::fs::PermissionsExt;

        let dir = tempfile::tempdir().unwrap();
        known(&dir)
            .remember(&host("host"), &new_certificate())
            .unwrap();

        let folder = dir.path().join("remote");
        let mode = |path: &Path| fs::metadata(path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode(&folder), 0o700);
        assert_eq!(mode(&folder.join("hosts.json")), 0o600);
    }

    #[test]
    fn a_damaged_file_is_named_and_not_replaced() {
        let dir = tempfile::tempdir().unwrap();
        let known = known(&dir);
        known.remember(&host("host"), &new_certificate()).unwrap();
        let file = dir.path().join("remote").join("hosts.json");
        let secret = BASE64.encode("secret");
        for damaged in [
            "{ \"host".to_owned(),
            r#"{ "not a name": "" }"#.to_owned(),
            r#"{ "server": "%" }"#.to_owned(),
            format!(r#"{{ "server": "{secret}" }}"#),
        ] {
            fs::write(&file, &damaged).unwrap();

            for error in [
                known.certificate(&host("host")).unwrap_err(),
                known
                    .remember(&host("host"), &new_certificate())
                    .unwrap_err(),
                known.forget(&host("host")).unwrap_err(),
            ] {
                let cause = error.source().unwrap().to_string();
                assert_eq!(cause, format!("{} is damaged", file.display()));
            }
            assert_eq!(fs::read_to_string(&file).unwrap(), damaged);
        }
    }

    #[test]
    fn nothing_is_written_before_a_host_is_paired() {
        let dir = tempfile::tempdir().unwrap();
        let known = known(&dir);

        assert!(known.certificate(&host("host")).unwrap().is_none());
        assert!(!dir.path().join("remote").exists());

        known.forget(&host("host")).unwrap();
        assert!(!dir.path().join("remote").join("hosts.json").exists());
        assert!(!dir.path().join("remote").join("identity.json").exists());
    }

    #[test]
    fn a_host_name_that_is_no_client_name_becomes_partitur() {
        for (host_name, name) in [
            ("thinkpad", "thinkpad"),
            ("", "Partitur"),
            ("two\nlines", "Partitur"),
        ] {
            assert_eq!(client_name(host_name.into()).to_string(), name);
        }
        #[cfg(unix)]
        {
            let bytes = std::os::unix::ffi::OsStringExt::from_vec(vec![0xff]);
            assert_eq!(client_name(bytes).to_string(), "Partitur");
        }
        let dir = tempfile::tempdir().unwrap();
        let own = client_name(gethostname::gethostname());
        assert_eq!(known(&dir).client(), own);
    }
}
