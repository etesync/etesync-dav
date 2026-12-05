//! Self-signed certificate for serving DAV over HTTPS on localhost (macOS and Windows clients
//! insist on TLS), and trusting it in the OS store.
//!
//! Generated certificates meet Apple's requirements for TLS server certificates: at most 825 days
//! of validity, the `serverAuth` extended key usage and the host in the subjectAltName.

use std::path::Path;
use std::process::Command;

use anyhow::{Context, Result, bail};
use etesync_dav_store::config::write_private;
use rcgen::{
    CertificateParams, DistinguishedName, DnType, ExtendedKeyUsagePurpose, KeyPair,
    KeyUsagePurpose, SanType,
};

pub const VALIDITY_DAYS: i64 = 825;

pub fn has_ssl(key: &Path, cert: &Path) -> bool {
    key.exists() && cert.exists()
}

/// macOS/Windows clients (Contacts.app, Calendar.app, Windows Calendar/People) require TLS.
pub fn needs_ssl(key: &Path, cert: &Path) -> bool {
    (cfg!(target_os = "macos") || cfg!(windows)) && !has_ssl(key, cert)
}

/// Generate a key and certificate for localhost (no-op if a key already exists, unless `force`).
pub fn generate(key_path: &Path, cert_path: &Path, force: bool) -> Result<bool> {
    if key_path.exists() && !force {
        println!("Skipping key generation as already exists.");
        return Ok(false);
    }
    let key = KeyPair::generate().context("generating a key")?;
    let mut params = CertificateParams::default();
    let mut dn = DistinguishedName::new();
    dn.push(DnType::CommonName, "localhost");
    dn.push(DnType::OrganizationName, "EteSync DAV (local)");
    params.distinguished_name = dn;
    params.subject_alt_names = vec![
        SanType::DnsName("localhost".try_into()?),
        SanType::IpAddress("127.0.0.1".parse()?),
        SanType::IpAddress("::1".parse()?),
    ];
    params.extended_key_usages = vec![ExtendedKeyUsagePurpose::ServerAuth];
    params.key_usages = vec![
        KeyUsagePurpose::DigitalSignature,
        KeyUsagePurpose::KeyEncipherment,
    ];
    let now = time::OffsetDateTime::now_utc();
    params.not_before = now - time::Duration::days(1);
    params.not_after = now + time::Duration::days(VALIDITY_DAYS - 1);
    let cert = params
        .self_signed(&key)
        .context("self-signing the certificate")?;
    write_private(key_path, key.serialize_pem().as_bytes())?;
    write_private(cert_path, cert.pem().as_bytes())?;
    Ok(true)
}

/// Trust the certificate in the OS store (macOS keychain / Windows current-user root store).
pub fn trust(cert_path: &Path) -> Result<()> {
    if cfg!(target_os = "macos") {
        run(Command::new("security").arg("import").arg(cert_path))?;
        run(Command::new("security")
            .args(["add-trusted-cert", "-p", "ssl"])
            .arg(cert_path))
    } else if cfg!(windows) {
        run(Command::new("powershell.exe")
            .args(["Import-Certificate", "-FilePath"])
            .arg(format!("\"{}\"", cert_path.display()))
            .args(["-CertStoreLocation", r"Cert:\CurrentUser\Root"]))
    } else {
        bail!(
            "Trusting the certificate is only supported on macOS and Windows; add {} to your system's trust store manually if needed.",
            cert_path.display()
        )
    }
}

fn run(cmd: &mut Command) -> Result<()> {
    let status = cmd.status().with_context(|| format!("running {cmd:?}"))?;
    if !status.success() {
        bail!("{cmd:?} failed with {status}");
    }
    Ok(())
}
