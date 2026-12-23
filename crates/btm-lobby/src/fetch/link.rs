//! Filling in the "publish mod" form from a link to a manifest on GitHub (docs/DESIGN.md 7.7).

use lobby_core::mods::DESCRIPTION_MAX;
use lobby_core::text::clean_text;
use percent_encoding::percent_decode_str;
use serde::de::DeserializeOwned;

use super::*;

const MANIFEST_NAME: &str = "mod.json";
/// A branch's name can have slashes, so where it ends in a link has to be tried; at most this often.
const REFS_MAX: usize = 4;
const RELEASES_ASKED: usize = 30;

/// A link to a mod's manifest on GitHub, as copied from the browser.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GithubLink {
    /// A file in a repository.
    File {
        /// `owner/repo`.
        repo: String,
        /// The branch, tag or commit and then the file's path, still percent-encoded.
        ref_and_path: Vec<String>,
    },
    /// A release, and the manifest's file name when the link has it.
    Release {
        release: GithubRelease,
        file: Option<String>,
    },
}

impl GithubLink {
    pub fn parse(text: &str) -> Option<Self> {
        let text = text.trim();
        let url = if text.contains("://") {
            source_url(text)?
        } else {
            source_url(&format!("https://{text}"))?
        };
        let path: Vec<&str> = url.path_segments()?.collect();
        let [owner, name, rest @ ..] = &path[..] else {
            return None;
        };
        if owner.is_empty() || name.is_empty() {
            return None;
        }
        let repo = format!("{owner}/{name}");
        let file = |parts: &[&str]| {
            (parts.len() > 1 && parts.iter().all(|p| !p.is_empty())).then(|| Self::File {
                repo: repo.clone(),
                ref_and_path: parts.iter().map(|p| p.to_string()).collect(),
            })
        };
        let release = |tag: &[&str], file: Option<&str>| {
            Some(Self::Release {
                release: GithubRelease::new(&repo, &decode(&tag.join("/"))?)?,
                file: file.map(str::to_string),
            })
        };
        if url.host_str() == Some(RAW_HOST) {
            return file(rest);
        }
        if !is_github(&url) {
            return None;
        }
        match rest {
            ["blob" | "raw", rest @ ..] => file(rest),
            ["releases", "download", tag @ .., name] if !name.is_empty() => {
                release(tag, Some(name))
            }
            ["releases", "tag", tag @ ..] => release(tag, None),
            _ => None,
        }
    }
}

fn decode(s: &str) -> Option<String> {
    Some(percent_decode_str(s).decode_utf8().ok()?.into_owned())
}

/// What a link says about a mod, to fill in the form with.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LinkedMod {
    pub name: String,
    pub version: String,
    /// The manifest's URL, which names a commit or a release.
    pub url: Url,
    pub sources: PartSources,
    /// The files that the linked release doesn't have.
    pub missing: Vec<String>,
    /// Why the repository's releases couldn't be searched for the files.
    pub unsearched: Option<String>,
    /// `owner/repo`.
    pub repo: String,
    /// The repository's description, when it is likely to be the mod's.
    pub about: String,
}

#[derive(Deserialize)]
struct GhCommit {
    sha: String,
}

#[derive(Deserialize)]
struct GhRepo {
    #[serde(default)]
    description: Option<String>,
}

#[derive(Deserialize)]
struct GhTagged {
    tag_name: String,
    #[serde(flatten)]
    release: GhRelease,
}

fn is_named(url: &Url, name: &str) -> bool {
    file_of(url) == Some(name)
}

fn file_of(url: &Url) -> Option<&str> {
    url.path_segments()?.next_back()
}

/// The manifest among a release's files: the one named, else `mod.json`, else the only JSON file.
fn pick_manifest(assets: &[Url], name: Option<&str>) -> Option<Url> {
    let find = |name| assets.iter().find(|u| is_named(u, name));
    if let Some(name) = name {
        return find(name).cloned();
    }
    let mut json = assets
        .iter()
        .filter(|u| file_of(u).is_some_and(|f| f.ends_with(".json")));
    find(MANIFEST_NAME)
        .or_else(|| json.next().filter(|_| json.next().is_none()))
        .cloned()
}

impl Fetcher<'_> {
    /// Reads GitHub's answer for `path` of its API.
    pub(super) fn api<T: DeserializeOwned>(&mut self, path: &str) -> Result<T, Miss> {
        let url = Url::parse(&format!("{}/{path}", self.github.api))
            .map_err(|e| Miss::Source(e.to_string()))?;
        let hosts = self.github.hosts.clone();
        let mut body = Vec::new();
        self.get_as(|_| false, &url, &hosts, RELEASE_MAX, &mut body)?;
        serde_json::from_slice(&body)
            .map_err(|e| Miss::Source(format!("GitHub's answer can't be read: {e}")))
    }

    /// The manifest of a link to a file: its URL at the commit the link names now, and its bytes.
    fn pinned(&mut self, repo: &str, ref_and_path: &[String]) -> Result<(Url, Vec<u8>), Miss> {
        let first = match ref_and_path {
            [refs, kind, ..] if refs == "refs" && (kind == "heads" || kind == "tags") => 3,
            _ => 1,
        };
        let mut why = Vec::new();
        for n in (first..ref_and_path.len()).take(REFS_MAX) {
            let (name, path) = ref_and_path.split_at(n);
            let got = self
                .commit(repo, name)
                .and_then(|commit| self.file_at(repo, &commit, path));
            match got {
                Ok(got) => return Ok(got),
                Err(Miss::Source(e)) => why.push(e),
                Err(stop) => return Err(stop),
            }
            if is_commit(&name[0]) {
                break;
            }
        }
        why.dedup();
        Err(Miss::Stop(format!(
            "can't find the link's file in {repo}: is the repository public?{}",
            reasons(&why)
        )))
    }

    /// The commit a branch, tag or commit is at.
    fn commit(&mut self, repo: &str, name: &[String]) -> Result<String, Miss> {
        if let [commit] = name
            && is_commit(commit)
        {
            return Ok(commit.clone());
        }
        let none = || Miss::Source("no such branch, tag or commit".into());
        let name = decode(&name.join("/")).ok_or_else(none)?;
        let query = format!("repos/{repo}/commits?per_page=1&sha={}", encode_path(&name));
        let commits: Vec<GhCommit> = self.api(&query)?;
        let sha = commits.into_iter().map(|c| c.sha).find(|c| is_commit(c));
        sha.ok_or_else(none)
    }

    fn file_at(
        &mut self,
        repo: &str,
        commit: &str,
        path: &[String],
    ) -> Result<(Url, Vec<u8>), Miss> {
        let url = format!("{}/{repo}/{commit}/{}", self.github.raw, path.join("/"));
        let url = source_url(&url).ok_or_else(|| Miss::Stop("the link is too long".into()))?;
        let bytes = self.manifest_at(&url)?;
        Ok((url, bytes))
    }

    fn manifest_at(&mut self, url: &Url) -> Result<Vec<u8>, Miss> {
        let mut bytes = Vec::new();
        self.get(url, &hosts_for(url), MANIFEST_MAX, &mut bytes)?;
        Ok(bytes)
    }

    /// The release of `repo` with the most of the mod's parts, the newest of those.
    fn release_with(&mut self, repo: &str, m: &Manifest) -> Result<Option<GithubRelease>, Miss> {
        let all: Vec<GhTagged> =
            self.api(&format!("repos/{repo}/releases?per_page={RELEASES_ASKED}"))?;
        // GitHub lists the newest first, and max_by_key takes the last of equals
        Ok(all
            .iter()
            .rev()
            .filter_map(|r| {
                let assets = r.release.by_digest();
                let has = m.parts.iter().filter(|p| assets.contains_key(&p.digest));
                Some((has.count(), GithubRelease::new(repo, &r.tag_name)?))
            })
            .filter(|(has, _)| *has > 0)
            .max_by_key(|(has, _)| *has)
            .map(|(_, r)| r))
    }

    /// The repository's description: only a suggestion, so empty when GitHub doesn't say.
    fn about(&mut self, repo: &str) -> Result<String, Miss> {
        match self.api::<GhRepo>(&format!("repos/{repo}")) {
            Ok(r) => Ok(clean_text(
                &r.description.unwrap_or_default(),
                DESCRIPTION_MAX,
            )),
            Err(Miss::Source(_)) => Ok(String::new()),
            Err(stop) => Err(stop),
        }
    }

    /// Reads the manifest a link names and finds where its parts are, without downloading them.
    pub fn read_link(&mut self, link: &GithubLink) -> Result<LinkedMod, String> {
        self.linked(link).map_err(|e| e.to_string())
    }

    fn linked(&mut self, link: &GithubLink) -> Result<LinkedMod, Miss> {
        let mut missing = Vec::new();
        let mut unsearched = None;
        let (repo, url, m, sources, describes) = match link {
            GithubLink::File { repo, ref_and_path } => {
                let (url, bytes) = self.pinned(repo, ref_and_path)?;
                let m = checked(&bytes)?;
                let github = match self.release_with(repo, &m) {
                    Ok(r) => r,
                    // the files may all be in the repository
                    Err(Miss::Source(e)) => {
                        unsearched = Some(e);
                        None
                    }
                    Err(stop) => return Err(stop),
                };
                let sources = PartSources {
                    base: url.join(".").ok(),
                    github,
                    ..PartSources::default()
                };
                // a mod in a folder is one of several things in its repository
                let under = url
                    .as_str()
                    .strip_prefix(&self.github.raw)
                    .unwrap_or_default();
                let at_root = under.split('/').count() == 5;
                (repo.clone(), url, m, sources, at_root)
            }
            GithubLink::Release { release, file } => {
                let assets = self.release(release).map_err(Miss::Stop)?;
                let url = pick_manifest(&assets.all, file.as_deref()).ok_or_else(|| {
                    Miss::Stop(format!(
                        "the release {} of {} has no file {}",
                        release.tag,
                        release.repo(),
                        file.as_deref().unwrap_or(MANIFEST_NAME)
                    ))
                })?;
                let m = checked(&self.manifest_at(&url)?)?;
                let lost = |p: &&Part| !assets.by_digest.contains_key(&p.digest);
                missing.extend(
                    m.parts
                        .iter()
                        .filter(lost)
                        .map(|p| file_name(p).to_string()),
                );
                let sources = PartSources {
                    github: Some(release.clone()),
                    ..PartSources::default()
                };
                (release.repo(), url, m, sources, true)
            }
        };
        let about = if describes {
            self.about(&repo)?
        } else {
            String::new()
        };
        Ok(LinkedMod {
            name: m.name,
            version: m.version,
            url,
            sources,
            missing,
            unsearched,
            repo,
            about,
        })
    }
}
