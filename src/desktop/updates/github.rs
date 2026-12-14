use std::cmp::Ordering;
use std::ffi::c_void;
use std::io;
use std::mem::size_of_val;
use std::ptr::{null, null_mut};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use semver::Version;
use serde::Deserialize;
use windows_sys::Win32::Networking::WinHttp::{
    WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY, WINHTTP_DISABLE_COOKIES, WINHTTP_DISABLE_REDIRECTS,
    WINHTTP_FLAG_SECURE, WINHTTP_OPTION_DISABLE_FEATURE, WINHTTP_QUERY_CUSTOM,
    WINHTTP_QUERY_FLAG_NUMBER, WINHTTP_QUERY_LOCATION, WINHTTP_QUERY_STATUS_CODE,
    WinHttpCloseHandle, WinHttpConnect, WinHttpOpen, WinHttpOpenRequest, WinHttpQueryHeaders,
    WinHttpReadData, WinHttpReceiveResponse, WinHttpSendRequest, WinHttpSetOption,
    WinHttpSetTimeouts,
};

use super::{RETRY_INTERVAL, Status, VERSION, package};
use crate::desktop::shell::wide;

const HOST: &str = "api.github.com";
const ENDPOINT: &str = "/repos/newwuyu/SwitchEnvVar/releases/latest";
const HEADERS: &str = "Accept: application/vnd.github+json\r\nX-GitHub-Api-Version: 2022-11-28\r\n";
const MAX_RESPONSE_BYTES: usize = 512 * 1024;

#[derive(Deserialize)]
struct Release {
    tag_name: String,
    draft: bool,
    prerelease: bool,
    assets: Vec<Asset>,
}

#[derive(Deserialize)]
struct Asset {
    name: String,
    state: String,
    size: u64,
}

impl Release {
    fn status(self, current: &Version) -> io::Result<Status> {
        let version = self
            .tag_name
            .strip_prefix('v')
            .and_then(|tag| Version::parse(tag).ok())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid release version"))?;
        if self.draft
            || self.prerelease
            || !version.pre.is_empty()
            || version.cmp_precedence(current) != Ordering::Greater
        {
            return Ok(Status::Current);
        }
        let package = format!("SwitchEnvVar-{version}-windows-x64-portable.zip");
        let uploaded = |name: &str| {
            self.assets
                .iter()
                .any(|asset| asset.name == name && asset.state == "uploaded" && asset.size > 0)
        };
        Ok(if !uploaded(&package) && !uploaded(super::PORTABLE) {
            Status::NoCompatiblePackage
        } else if package::trusted_key().is_some()
            && [package::MANIFEST, package::SIGNATURE, package::PAYLOAD]
                .into_iter()
                .all(uploaded)
        {
            Status::Signed(version)
        } else {
            Status::Available(version)
        })
    }
}

pub(super) fn check() -> io::Result<Status> {
    let response = get(HOST, ENDPOINT, HEADERS, MAX_RESPONSE_BYTES)?;
    match response.status {
        200 => {
            let release: Release = serde_json::from_slice(&response.body)?;
            let current = Version::parse(VERSION).expect("Cargo.toml version");
            release.status(&current)
        }
        403 | 429 => Ok(Status::RateLimited(
            response.retry_after.unwrap_or(RETRY_INTERVAL),
        )),
        status => Err(io::Error::other(format!("GitHub HTTP {status}"))),
    }
}

struct HttpHandle(*mut c_void);

impl HttpHandle {
    fn new(handle: *mut c_void) -> io::Result<Self> {
        if handle.is_null() {
            Err(io::Error::last_os_error())
        } else {
            Ok(Self(handle))
        }
    }
}

impl Drop for HttpHandle {
    fn drop(&mut self) {
        unsafe { WinHttpCloseHandle(self.0) };
    }
}

pub(super) fn download_asset(version: &Version, asset: &str, limit: usize) -> io::Result<Vec<u8>> {
    let url =
        format!("https://github.com/newwuyu/SwitchEnvVar/releases/download/v{version}/{asset}");
    download(url, limit)
}

pub(super) fn latest_signed_release() -> io::Result<Status> {
    let key = package::trusted_key().ok_or_else(|| io::Error::other("缺少可信发布公钥。"))?;
    let latest =
        |name| format!("https://github.com/newwuyu/SwitchEnvVar/releases/latest/download/{name}");
    let manifest = download(latest(package::MANIFEST), package::MAX_MANIFEST)?;
    let signature = download(latest(package::SIGNATURE), 64)?;
    let version = package::signed_version(&manifest, &signature, &key)?;
    let current = Version::parse(VERSION).expect("Cargo package version");
    Ok(if version.cmp_precedence(&current).is_gt() {
        Status::Signed(version)
    } else {
        Status::Current
    })
}

fn download(mut url: String, limit: usize) -> io::Result<Vec<u8>> {
    for _ in 0..4 {
        let (host, path) = asset_location(&url)?;
        let response = get(host, &format!("/{path}"), "", limit)?;
        match (response.status, response.redirect) {
            (200, _) => return Ok(response.body),
            (301 | 302 | 303 | 307 | 308, Some(location)) => url = location,
            (status, _) => {
                return Err(io::Error::other(format!(
                    "更新附件下载失败（HTTP {status}）。"
                )));
            }
        }
    }
    Err(io::Error::other("更新附件重定向次数过多。"))
}

fn asset_location(url: &str) -> io::Result<(&str, &str)> {
    let parts = url
        .strip_prefix("https://")
        .and_then(|url| url.split_once('/'));
    parts
        .filter(|(host, path)| {
            matches!(
                *host,
                "github.com"
                    | "release-assets.githubusercontent.com"
                    | "objects.githubusercontent.com"
            ) && !path
                .bytes()
                .any(|byte| byte.is_ascii_control() || byte == b'\\')
        })
        .ok_or_else(|| io::Error::other("更新附件的地址不属于 GitHub Releases。"))
}

struct Response {
    status: u32,
    body: Vec<u8>,
    redirect: Option<String>,
    retry_after: Option<Duration>,
}

fn get(host: &str, path: &str, headers: &str, limit: usize) -> io::Result<Response> {
    let agent = wide(&format!("SwitchEnvVar/{VERSION}"));
    let host = wide(host);
    let path = wide(path);
    let method = wide("GET");
    let headers = wide(headers);
    let disabled = WINHTTP_DISABLE_COOKIES | WINHTTP_DISABLE_REDIRECTS;
    let deadline = Instant::now() + Duration::from_secs(20);

    unsafe {
        let session = HttpHandle::new(WinHttpOpen(
            agent.as_ptr(),
            WINHTTP_ACCESS_TYPE_AUTOMATIC_PROXY,
            null(),
            null(),
            0,
        ))?;
        if WinHttpSetTimeouts(session.0, 4_000, 4_000, 4_000, 6_000) == 0 {
            return Err(io::Error::last_os_error());
        }
        let connection = HttpHandle::new(WinHttpConnect(session.0, host.as_ptr(), 443, 0))?;
        let request = HttpHandle::new(WinHttpOpenRequest(
            connection.0,
            method.as_ptr(),
            path.as_ptr(),
            null(),
            null(),
            null(),
            WINHTTP_FLAG_SECURE,
        ))?;
        if WinHttpSetOption(
            request.0,
            WINHTTP_OPTION_DISABLE_FEATURE,
            (&raw const disabled).cast(),
            size_of_val(&disabled) as u32,
        ) == 0
            || WinHttpSendRequest(request.0, headers.as_ptr(), u32::MAX, null(), 0, 0, 0) == 0
            || WinHttpReceiveResponse(request.0, null_mut()) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let mut status = 0u32;
        let mut status_len = size_of_val(&status) as u32;
        if WinHttpQueryHeaders(
            request.0,
            WINHTTP_QUERY_STATUS_CODE | WINHTTP_QUERY_FLAG_NUMBER,
            null(),
            (&raw mut status).cast(),
            &mut status_len,
            null_mut(),
        ) == 0
        {
            return Err(io::Error::last_os_error());
        }
        let redirect = if matches!(status, 301 | 302 | 303 | 307 | 308) {
            query_header(&request, WINHTTP_QUERY_LOCATION, None)
        } else {
            None
        };
        let retry_after = if matches!(status, 403 | 429) {
            retry_delay(&request)
        } else {
            None
        };
        let mut body = Vec::new();
        if status == 200 {
            let mut buffer = [0u8; 8192];
            loop {
                let mut count = 0;
                if Instant::now() >= deadline {
                    return Err(io::ErrorKind::TimedOut.into());
                }
                if WinHttpReadData(
                    request.0,
                    buffer.as_mut_ptr().cast(),
                    buffer.len() as u32,
                    &mut count,
                ) == 0
                {
                    return Err(io::Error::last_os_error());
                }
                if count == 0 {
                    break;
                }
                if body.len() + count as usize > limit {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidData,
                        "更新附件超出大小限制。",
                    ));
                }
                body.extend_from_slice(&buffer[..count as usize]);
            }
        }
        Ok(Response {
            status,
            body,
            redirect,
            retry_after,
        })
    }
}

fn query_header(request: &HttpHandle, kind: u32, name: Option<&str>) -> Option<String> {
    let name = name.map(wide);
    let mut text = [0u16; 4096];
    let mut bytes = size_of_val(&text) as u32;
    if unsafe {
        WinHttpQueryHeaders(
            request.0,
            kind,
            name.as_ref().map_or(null(), |name| name.as_ptr()),
            text.as_mut_ptr().cast(),
            &mut bytes,
            null_mut(),
        )
    } == 0
    {
        return None;
    }
    let length = (bytes as usize / 2).min(text.len());
    String::from_utf16(&text[..length]).ok()
}

fn retry_delay(request: &HttpHandle) -> Option<Duration> {
    let header = |name| query_header(request, WINHTTP_QUERY_CUSTOM, Some(name));
    let retry = header("Retry-After").and_then(|value| value.parse::<u64>().ok());
    let reset = if header("X-RateLimit-Remaining").as_deref() == Some("0") {
        let now = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
        header("X-RateLimit-Reset")
            .and_then(|value| value.parse::<u64>().ok())
            .map(|reset| reset.saturating_sub(now).saturating_add(1))
    } else {
        None
    };
    retry
        .into_iter()
        .chain(reset)
        .max()
        .map(|seconds| Duration::from_secs(seconds.clamp(60, 86_400)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn release(tag: &str, asset: &str) -> Release {
        serde_json::from_value(serde_json::json!({
            "tag_name": tag,
            "draft": false,
            "prerelease": false,
            "assets": [{"name": asset, "state": "uploaded", "size": 17}],
        }))
        .unwrap()
    }

    #[test]
    fn manual_exe_is_optional_and_does_not_replace_the_legacy_payload() {
        let current = Version::new(0, 5, 1);
        let status = |files: &[&str]| {
            let mut r = release("v0.5.2", "SwitchEnvVar-0.5.2-windows-x64-portable.zip");
            r.assets.extend(files.iter().map(|name| Asset {
                name: name.to_string(),
                state: "uploaded".into(),
                size: 1,
            }));
            r.status(&current).unwrap()
        };
        let mut files = vec![package::MANIFEST, package::SIGNATURE, package::PAYLOAD];
        let signed = package::trusted_key().is_some();
        assert_eq!(matches!(status(&files), Status::Signed(_)), signed);
        files.push("SwitchEnv.exe");
        assert_eq!(matches!(status(&files), Status::Signed(_)), signed);
        files.retain(|name| *name != package::PAYLOAD);
        assert!(matches!(status(&files), Status::Available(_)));
    }

    #[test]
    fn offers_only_newer_stable_releases_with_a_finished_x64_package() {
        let current = Version::parse("0.3.9").unwrap();
        let x64 = "SwitchEnvVar-0.3.10-windows-x64-portable.zip";
        let status = release("v0.3.10", x64).status(&current).unwrap();
        assert!(matches!(status, Status::Available(version) if version == Version::new(0, 3, 10)));
        for tag in ["v0.3.8", "v0.3.9", "v0.3.9+local", "v0.3.10-rc.1"] {
            assert!(matches!(
                release(tag, x64).status(&current).unwrap(),
                Status::Current
            ));
        }
        let mut draft = release("v0.3.10", x64);
        draft.draft = true;
        assert!(matches!(draft.status(&current).unwrap(), Status::Current));
        let mut preview = release("v0.3.10", x64);
        preview.prerelease = true;
        assert!(matches!(preview.status(&current).unwrap(), Status::Current));
        let mut incomplete = release("v0.3.10", x64);
        incomplete.assets[0].state = "new".into();
        assert!(matches!(
            incomplete.status(&current).unwrap(),
            Status::NoCompatiblePackage
        ));
        let arm = "SwitchEnvVar-0.3.10-windows-arm64-portable.zip";
        assert!(matches!(
            release("v0.3.10", arm).status(&current).unwrap(),
            Status::NoCompatiblePackage
        ));
        assert!(
            release("v0.3.10/another-page", x64)
                .status(&current)
                .is_err()
        );
    }

    #[test]
    #[ignore = "requires access to the public GitHub Releases API"]
    fn reads_the_public_release_with_winhttp() {
        match check().unwrap() {
            Status::Current
            | Status::Available(_)
            | Status::Signed(_)
            | Status::NoCompatiblePackage => {
                eprintln!("GitHub release metadata read successfully");
            }
            Status::RateLimited(delay) => {
                assert!(delay >= Duration::from_secs(60));
                eprintln!(
                    "GitHub rate limit respected, retry in {} seconds",
                    delay.as_secs()
                );
            }
            Status::Unavailable => panic!("unexpected status for the public release"),
        }
    }

    #[test]
    #[ignore = "requires access to the public GitHub Releases CDN"]
    fn reads_the_signed_manifest_without_the_rest_api() {
        assert!(matches!(
            latest_signed_release().unwrap(),
            Status::Current | Status::Signed(_)
        ));
    }

    #[test]
    #[ignore = "requires access to the public GitHub Releases CDN"]
    fn downloads_an_asset_after_the_github_redirect() {
        let bytes = download_asset(
            &Version::new(0, 2, 3),
            "SwitchEnvVar-0.2.3-portable.zip",
            256 * 1024,
        )
        .unwrap();
        assert!(bytes.starts_with(b"PK\x03\x04"));
    }
}
