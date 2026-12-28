//! GitHub release parsing, Android/Desktop asset selection and SHA256SUMS parsing.

use serde::{Deserialize, Serialize};

use super::semver::SemVer;

/// GitHub login casing can vary. Every other URL component must match exactly.
fn is_client_release_url(url: &str, suffix: &str) -> bool {
    let Some((owner, path)) = url
        .strip_prefix("https://github.com/")
        .and_then(|path| path.split_once('/'))
    else {
        return false;
    };
    owner.eq_ignore_ascii_case("ofnefo")
        && path.strip_prefix("MintRemote-Client/releases/") == Some(suffix)
}

/// Check the exact release page before offering a browser link or restoring one from disk.
pub fn is_client_release_page(url: &str, tag: &str) -> bool {
    super::is_strict_stable_tag(tag) && is_client_release_url(url, &format!("tag/{tag}"))
}

/// Desktop releases are around 12 MB.
const DESKTOP_MAX_SIZE: u64 = 512 << 20;

/// Returns `true` if `name` is a single relative filename without path separators, drive prefixes,
/// NUL bytes, or `.` / `..` traversal segments.
pub fn is_safe_asset_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && !name.contains("..")
        && !name.contains(['/', '\\', '\0', ':'])
}

/// One downloadable asset attached to a GitHub release.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct ReleaseAsset {
    pub name: String,
    pub url: String,
    pub size: i64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub digest: Option<String>,
}

/// Verified Desktop installer asset metadata.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopAsset {
    pub name: String,
    pub url: String,
    pub digest: String,
    pub size: u64,
}

/// Why a Desktop release has no runnable asset.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DesktopAssetError {
    NoInstaller,
    NoDigest,
    Address(String),
    Size,
}

/// The parts of a GitHub release that the Android and Desktop updaters inspect.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Release {
    pub tag: String,
    pub body: String,
    #[serde(default)]
    pub html_url: String,
    pub draft: bool,
    pub prerelease: bool,
    pub assets: Vec<ReleaseAsset>,
}

impl Release {
    /// Parses GitHub's `/releases/latest` JSON response.
    pub fn parse(json: &str) -> Result<Self, String> {
        let value: serde_json::Value =
            serde_json::from_str(json).map_err(|e| format!("unreadable release: {e}"))?;
        let tag = value
            .get("tag_name")
            .and_then(|v| v.as_str())
            .ok_or_else(|| "the release has no tag".to_owned())?
            .to_owned();
        let body = match value.get("body") {
            Some(serde_json::Value::String(s)) => s.clone(),
            _ => String::new(),
        };
        let html_url = value
            .get("html_url")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_owned();
        let draft = value
            .get("draft")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let prerelease = value
            .get("prerelease")
            .and_then(|v| v.as_bool())
            .unwrap_or(false);
        let mut assets = Vec::new();
        if let Some(list) = value.get("assets").and_then(|v| v.as_array()) {
            for item in list {
                let Some(obj) = item.as_object() else {
                    continue;
                };
                let Some(name) = obj.get("name").and_then(|v| v.as_str()) else {
                    continue;
                };
                let Some(url) = obj.get("browser_download_url").and_then(|v| v.as_str()) else {
                    continue;
                };
                let size = obj.get("size").and_then(|v| v.as_i64()).unwrap_or(-1);
                let digest = obj
                    .get("digest")
                    .and_then(|v| v.as_str())
                    .map(str::to_owned);
                assets.push(ReleaseAsset {
                    name: name.to_owned(),
                    url: url.to_owned(),
                    size,
                    digest,
                });
            }
        }
        Ok(Self {
            tag,
            body,
            html_url,
            draft,
            prerelease,
            assets,
        })
    }

    /// The version without a leading `v`.
    pub fn version(&self) -> String {
        SemVer::normalize(&self.tag)
    }

    /// Whether this release is a final one newer than `current_version`.
    pub fn is_update_for(&self, current_version: &str) -> bool {
        !self.draft
            && !self.prerelease
            && SemVer::parse(&self.tag).is_some_and(|r| !r.is_prerelease())
            && SemVer::is_newer(&self.tag, current_version)
    }

    /// The APK for this build: `nightjar-X.Y.Z.apk`, or `nightjar-X.Y.Z-root.apk` for root.
    pub fn apk_asset(&self, root: bool) -> Option<&ReleaseAsset> {
        let mut fallback = None;
        for asset in &self.assets {
            let lower = asset.name.to_ascii_lowercase();
            if !lower.ends_with(".apk") || lower.ends_with("-root.apk") != root {
                continue;
            }
            if lower.starts_with("nightjar-") {
                return Some(asset);
            }
            if fallback.is_none() {
                fallback = Some(asset);
            }
        }
        fallback
    }

    /// `SHA256SUMS-X.Y.Z.txt`, or `None` when the release has none.
    pub fn checksum_asset(&self) -> Option<&ReleaseAsset> {
        let wanted = format!("sha256sums-{}.txt", self.version().to_ascii_lowercase());
        let mut fallback = None;
        for asset in &self.assets {
            let lower = asset.name.to_ascii_lowercase();
            if !lower.starts_with("sha256sums") || !lower.ends_with(".txt") {
                continue;
            }
            if lower == wanted {
                return Some(asset);
            }
            if fallback.is_none() {
                fallback = Some(asset);
            }
        }
        fallback
    }

    /// Whether `asset.url` matches the pinned GitHub release download address for this release tag.
    pub fn is_pinned_download_url(&self, asset: &ReleaseAsset) -> bool {
        if !super::is_strict_stable_tag(&self.tag)
            || !is_safe_asset_name(&asset.name)
            || asset.name.contains(['%', '?', '#'])
        {
            return false;
        }
        is_client_release_url(&asset.url, &format!("download/{}/{}", self.tag, asset.name))
    }

    /// Validates and returns the named Desktop release asset.
    pub fn desktop_asset(&self, name: &str) -> Result<DesktopAsset, DesktopAssetError> {
        if !is_safe_asset_name(name) {
            return Err(DesktopAssetError::NoInstaller);
        }
        let found = self
            .assets
            .iter()
            .find(|asset| asset.name == name)
            .ok_or(DesktopAssetError::NoInstaller)?;
        if !self.is_pinned_download_url(found) {
            return Err(DesktopAssetError::Address(found.url.clone()));
        }
        let digest = found
            .digest
            .as_deref()
            .and_then(|d| d.strip_prefix("sha256:"))
            .filter(|d| d.len() == 64 && d.bytes().all(|b| b.is_ascii_hexdigit()))
            .ok_or(DesktopAssetError::NoDigest)?;
        let size = u64::try_from(found.size)
            .ok()
            .filter(|s| *s > 0 && *s <= DESKTOP_MAX_SIZE)
            .ok_or(DesktopAssetError::Size)?;
        Ok(DesktopAsset {
            name: name.to_owned(),
            url: found.url.clone(),
            digest: digest.to_ascii_lowercase(),
            size,
        })
    }

    /// Picks the first preferred Desktop asset name present in this release.
    pub fn select_desktop_asset(
        &self,
        names: &[String],
    ) -> Result<DesktopAsset, DesktopAssetError> {
        names
            .iter()
            .map(|name| self.desktop_asset(name))
            .find(|res| !matches!(res, Err(DesktopAssetError::NoInstaller)))
            .unwrap_or(Err(DesktopAssetError::NoInstaller))
    }
}

/// Reads `sha256sum` output (`hex  name` or `hex *name`) and formats digests.
pub struct ChecksumFile;

impl ChecksumFile {
    /// Returns the lowercase hex digest listed for `file_name`, or `None` when absent.
    pub fn find(sums: &str, file_name: &str) -> Option<String> {
        if file_name.is_empty() {
            return None;
        }
        for raw_line in sums.lines() {
            let line = raw_line.trim();
            if line.len() < 66 || !line.as_bytes()[..64].iter().all(u8::is_ascii_hexdigit) {
                continue;
            }
            let (hex_part, rest) = line.split_at(64);
            let sep_len = rest
                .bytes()
                .take_while(|&b| b == b' ' || b == b'\t')
                .count();
            if sep_len == 0 {
                continue;
            }
            let mut target = rest[sep_len..].trim_end();
            if let Some(after_star) = target.strip_prefix('*') {
                target = after_star;
            }
            if target.is_empty() {
                continue;
            }
            let base = target
                .rsplit_once(['/', '\\'])
                .map_or(target, |(_, name)| name);
            if base == file_name {
                return Some(hex_part.to_ascii_lowercase());
            }
        }
        None
    }

    pub fn hex(bytes: &[u8]) -> String {
        let mut out = String::with_capacity(bytes.len() * 2);
        for &b in bytes {
            use std::fmt::Write as _;
            let _ = write!(&mut out, "{b:02x}");
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn android_asset(name: &str, size: i64) -> String {
        format!(
            r#"{{"name":"{name}","size":{size},"browser_download_url":"https://github.com/ofnefo/MintRemote-Client/releases/download/v0.7.0/{name}"}}"#
        )
    }

    #[test]
    fn parses_release_and_picks_apk_and_checksum_assets() {
        let json = format!(
            r###"{{"tag_name":"v0.7.0","body":"## Changes\n- Faster","draft":false,"prerelease":false,"assets":[{},{},{},{}]}}"###,
            android_asset("nightjar-0.7.0-root.apk", 18008391),
            android_asset("nightjar-0.7.0.aab", 25129586),
            android_asset("nightjar-0.7.0.apk", 17987490),
            android_asset("SHA256SUMS-0.7.0.txt", 260)
        );
        let release = Release::parse(&json).unwrap();
        assert_eq!(release.version(), "0.7.0");
        assert_eq!(release.apk_asset(false).unwrap().name, "nightjar-0.7.0.apk");
        assert_eq!(
            release.apk_asset(true).unwrap().name,
            "nightjar-0.7.0-root.apk"
        );
        assert_eq!(
            release.checksum_asset().unwrap().name,
            "SHA256SUMS-0.7.0.txt"
        );
        assert!(release.is_update_for("0.6.0"));
        assert!(release.is_update_for("0.6.9-debug"));
        assert!(!release.is_update_for("0.7.0"));

        let only = |name: &str| {
            let asset = android_asset(name, 1);
            let json = format!(r#"{{"tag_name":"v0.8.0","body":null,"assets":[{asset}]}}"#);
            Release::parse(&json).unwrap()
        };
        let bundle = only("nightjar-0.8.0.aab");
        assert!(bundle.apk_asset(false).is_none() && bundle.apk_asset(true).is_none());
        assert!(bundle.checksum_asset().is_none());
        let no_root = only("nightjar-0.8.0.apk");
        assert!(no_root.apk_asset(false).is_some() && no_root.apk_asset(true).is_none());
    }

    #[test]
    fn client_release_page_pins_owner_repo_and_tag() {
        let url = "https://github.com/ofnefo/MintRemote-Client/releases/tag/v8.1.7";
        assert!(is_client_release_page(url, "v8.1.7"));
        assert!(!is_client_release_page(url, "v8.1.8"));
        assert!(!is_client_release_page(&format!("{url}?next=x"), "v8.1.7"));
        let old = url.replace("ofnefo/MintRemote-Client", "RamazanKara/nightjar");
        assert!(!is_client_release_page(&old, "v8.1.7"));
        assert!(!is_client_release_page(&format!("{url}/.."), "v8.1.7/.."));
    }

    #[test]
    fn mintremote_pins_mobile_and_desktop_assets_to_the_client_fork() {
        let mut release = Release::parse(
            r#"{"tag_name":"v8.1.7","assets":[{"name":"mintremote.apk","size":1000,"browser_download_url":"","digest":"sha256:ab12000000000000000000000000000000000000000000000000000000000000"}]}"#,
        )
        .unwrap();
        for (repo, accepted) in [
            ("ofnefo/MintRemote-Client", true),
            ("OFNEFO/MintRemote-Client", true),
            ("OfNeFo/MintRemote-Client", true),
            ("OFNEFO/mintremote-client", false),
            ("OFNEFOx/MintRemote-Client", false),
            ("OFNEFO/other/MintRemote-Client", false),
            ("RamazanKara/nightjar", false),
            ("ofnefo/MintRemote", false),
            ("ofnefo/MintRemote-Client-fake", false),
        ] {
            let page = format!("https://github.com/{repo}/releases/tag/v8.1.7");
            assert_eq!(is_client_release_page(&page, "v8.1.7"), accepted, "{repo}");
            release.assets[0].url =
                format!("https://github.com/{repo}/releases/download/v8.1.7/mintremote.apk");
            let asset = &release.assets[0];
            assert_eq!(release.is_pinned_download_url(asset), accepted, "{repo}");
            assert_eq!(
                release.desktop_asset(&asset.name).is_ok(),
                accepted,
                "{repo}"
            );
        }
        let valid =
            "https://github.com/OFNEFO/MintRemote-Client/releases/download/v8.1.7/mintremote.apk";
        for wrong in [
            valid.replace("https:", "http:"),
            valid.replace("github.com", "github.com.evil"),
            valid.replace("/releases/", "/Releases/"),
            valid.replace("/download/", "/Download/"),
            valid.replace("v8.1.7", "V8.1.7"),
            valid.replace("mintremote.apk", "MintRemote.apk"),
            format!("{valid}?redirect=1"),
        ] {
            release.assets[0].url = wrong;
            assert!(!release.is_pinned_download_url(&release.assets[0]));
        }
        for (tag, name) in [
            ("v8.1.7/..", "mintremote.apk"),
            ("v8.1.7", "SHA256SUMS/../elsewhere.txt"),
            ("v8.1.7", "SHA256SUMS%2fother.txt"),
            ("v8.1.7", "other?name=mintremote.apk"),
        ] {
            release.tag = tag.into();
            release.assets[0].name = name.into();
            release.assets[0].url = format!(
                "https://github.com/ofnefo/MintRemote-Client/releases/download/{tag}/{name}"
            );
            assert!(!release.is_pinned_download_url(&release.assets[0]));
        }
    }

    #[test]
    fn desktop_asset_validation_checks_url_digest_and_size() {
        let name = "nightjar-desktop-4.1.0-windows-x86_64-setup.exe";
        let good_url =
            format!("https://github.com/ofnefo/MintRemote-Client/releases/download/v4.1.0/{name}");
        let digest = "sha256:AB12000000000000000000000000000000000000000000000000000000000000";
        let json = format!(
            r#"{{"tag_name":"v4.1.0","draft":false,"prerelease":false,"html_url":"https://github.com/ofnefo/MintRemote-Client/releases/tag/v4.1.0","assets":[{{"name":"{name}","size":1000,"browser_download_url":"{good_url}","digest":"{digest}"}}]}}"#
        );
        let release = Release::parse(&json).unwrap();
        let asset = release.desktop_asset(name).unwrap();
        assert_eq!(asset.digest, digest[7..].to_ascii_lowercase());
        assert_eq!(asset.size, 1000);

        let evil_json = format!(
            r#"{{"tag_name":"v4.1.0","assets":[{{"name":"{name}","size":1000,"browser_download_url":"https://evil.example/{name}","digest":"{digest}"}}]}}"#
        );
        let evil = Release::parse(&evil_json).unwrap();
        assert_eq!(
            evil.desktop_asset(name),
            Err(DesktopAssetError::Address(format!(
                "https://evil.example/{name}"
            )))
        );

        let no_digest = format!(
            r#"{{"tag_name":"v4.1.0","assets":[{{"name":"{name}","size":1000,"browser_download_url":"{good_url}","digest":"md5:abcd"}}]}}"#
        );
        assert_eq!(
            Release::parse(&no_digest).unwrap().desktop_asset(name),
            Err(DesktopAssetError::NoDigest)
        );
    }

    #[test]
    fn checksum_file_matches_binary_text_and_path_entries() {
        let apk = "454f9e4a7f46253dcfa138208ea392a8e3c43e862659ef559b060f3d8fb1fd80";
        let sums = format!("{apk} *nightjar-0.7.0.apk\r\n");
        assert_eq!(
            ChecksumFile::find(&sums, "nightjar-0.7.0.apk").as_deref(),
            Some(apk)
        );
        assert_eq!(
            ChecksumFile::find(
                &format!(
                    "{}  app/build/outputs/nightjar-0.7.0.apk\n",
                    apk.to_uppercase()
                ),
                "nightjar-0.7.0.apk"
            )
            .as_deref(),
            Some(apk)
        );
        assert_eq!(
            ChecksumFile::find("# comment\n", "nightjar-0.7.0.apk"),
            None
        );
        // Non-ASCII line >= 66 bytes where byte 64 splits a multi-byte UTF-8 char must not panic.
        let multibyte_at_64 = format!(
            "{}é  ignored.apk\n{}  nightjar-0.7.0.apk\n",
            "a".repeat(63),
            apk
        );
        assert_eq!(
            ChecksumFile::find(&multibyte_at_64, "nightjar-0.7.0.apk").as_deref(),
            Some(apk)
        );
        let comment_at_64 = format!("# {}  ignored\n", "é".repeat(40));
        assert_eq!(
            ChecksumFile::find(&comment_at_64, "nightjar-0.7.0.apk"),
            None
        );
        assert_eq!(ChecksumFile::hex(&[0, 0xff, 0x10]), "00ff10");
    }

    #[test]
    fn is_safe_asset_name_rejects_traversal_separators_and_special_chars() {
        assert!(is_safe_asset_name("nightjar-0.7.0.apk"));
        assert!(is_safe_asset_name(
            "nightjar-desktop-4.1.0-windows-x86_64-setup.exe"
        ));
        for bad in [
            "",
            ".",
            "..",
            "../evil.apk",
            "..\\evil.exe",
            "a/b.apk",
            "a\\b.apk",
            "C:evil.exe",
            "evil\0.apk",
            "nightjar..apk",
        ] {
            assert!(!is_safe_asset_name(bad), "must reject {bad:?}");
        }

        let unsafe_name = "../evil-setup.exe";
        let rel = Release {
            tag: "v4.1.0".into(),
            body: String::new(),
            html_url: String::new(),
            draft: false,
            prerelease: false,
            assets: vec![ReleaseAsset {
                name: unsafe_name.into(),
                url: format!(
                    "https://github.com/ofnefo/MintRemote-Client/releases/download/v4.1.0/{unsafe_name}"
                ),
                size: 1000,
                digest: Some(
                    "sha256:ab12000000000000000000000000000000000000000000000000000000000000"
                        .into(),
                ),
            }],
        };
        assert_eq!(
            rel.desktop_asset(unsafe_name),
            Err(DesktopAssetError::NoInstaller)
        );
    }
}
