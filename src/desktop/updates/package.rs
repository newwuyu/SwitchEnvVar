use std::fs;
use std::io;
use std::path::Path;

use ed25519_dalek::{Signature, VerifyingKey};
use semver::Version;
use serde::Deserialize;
use sha2::{Digest, Sha256};

use super::{VERSION, github};

pub(super) const MANIFEST: &str = "SwitchEnvVar-update-windows-x64.json";
pub(super) const SIGNATURE: &str = "SwitchEnvVar-update-windows-x64.sig";
pub(super) const PAYLOAD: &str = "SwitchEnvVar-update-windows-x64.exe";
const MAX_MANIFEST: usize = 4096;
const MAX_EXE: usize = 64 * 1024 * 1024;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Manifest {
    schema: u32,
    target: String,
    version: String,
    size: usize,
    sha256: String,
}

pub(super) struct Package {
    pub manifest: Vec<u8>,
    pub signature: Vec<u8>,
    pub executable: Vec<u8>,
}

pub(super) fn trusted_key() -> Option<VerifyingKey> {
    let encoded = option_env!("SWITCHENV_UPDATE_PUBLIC_KEY")?;
    let mut bytes = [0; 32];
    hex::decode_to_slice(encoded, &mut bytes).ok()?;
    let key = VerifyingKey::from_bytes(&bytes).ok()?;
    (!key.is_weak()).then_some(key)
}

impl Package {
    pub fn download(version: &Version) -> io::Result<Self> {
        let manifest = github::download_asset(version, MANIFEST, MAX_MANIFEST)?;
        let signature = github::download_asset(version, SIGNATURE, 64)?;
        let description = validate_manifest(&manifest, &signature, version)?;
        let executable = github::download_asset(version, PAYLOAD, description.size)?;
        let package = Self {
            manifest,
            signature,
            executable,
        };
        package.verify(version)?;
        Ok(package)
    }

    pub fn read(directory: &Path) -> io::Result<Self> {
        Ok(Self {
            manifest: read_limit(&directory.join(MANIFEST), MAX_MANIFEST)?,
            signature: read_limit(&directory.join(SIGNATURE), 64)?,
            executable: read_limit(&directory.join(PAYLOAD), MAX_EXE)?,
        })
    }

    pub fn verify(&self, version: &Version) -> io::Result<()> {
        let description = validate_manifest(&self.manifest, &self.signature, version)?;
        if self.executable.len() != description.size
            || hex::encode(Sha256::digest(&self.executable)) != description.sha256
        {
            return Err(io::Error::other("更新程序的大小或 SHA-256 不匹配。"));
        }
        Ok(())
    }
}

fn read_limit(path: &Path, limit: usize) -> io::Result<Vec<u8>> {
    use std::io::Read;
    let mut bytes = Vec::new();
    fs::File::open(path)?
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes)?;
    if bytes.len() > limit {
        return Err(io::Error::other("更新附件超出大小限制。"));
    }
    Ok(bytes)
}

fn validate_manifest(bytes: &[u8], signature: &[u8], expected: &Version) -> io::Result<Manifest> {
    let key = trusted_key().ok_or_else(|| io::Error::other("此版本没有配置可信发布公钥。"))?;
    manifest_with_key(bytes, signature, expected, &key)
}

fn manifest_with_key(
    bytes: &[u8],
    signature: &[u8],
    expected: &Version,
    key: &VerifyingKey,
) -> io::Result<Manifest> {
    let bad_signature = || io::Error::other("更新清单的发布签名无效。");
    if bytes.len() > MAX_MANIFEST {
        return Err(io::Error::other("更新清单超出大小限制。"));
    }
    let signature = Signature::from_slice(signature).map_err(|_| bad_signature())?;
    key.verify_strict(bytes, &signature)
        .map_err(|_| bad_signature())?;
    let manifest: Manifest = serde_json::from_slice(bytes)?;
    let current = Version::parse(VERSION).expect("Cargo package version");
    let mut digest = [0; 32];
    if manifest.schema != 1
        || manifest.target != "windows-x64"
        || manifest.version != expected.to_string()
        || !expected.build.is_empty()
        || (!cfg!(feature = "update-test") && !expected.pre.is_empty())
        || !expected.cmp_precedence(&current).is_gt()
        || !(1..=MAX_EXE).contains(&manifest.size)
        || hex::decode_to_slice(&manifest.sha256, &mut digest).is_err()
    {
        return Err(io::Error::other("更新清单中的版本、平台或文件信息不适用。"));
    }
    Ok(manifest)
}
