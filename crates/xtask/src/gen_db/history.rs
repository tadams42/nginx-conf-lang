//! Which nginx releases had which directive, from the `ngx_command_t` arrays of every release tag.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fmt;
use std::rc::Rc;
use std::str::FromStr;

use anyhow::Result;

use super::c_facts::{self, SrcDirective};
use super::c_scrape;
use super::sources::Repo;

/// An nginx release version.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Version(pub u32, pub u32, pub u32);

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.0, self.1, self.2)
    }
}

impl FromStr for Version {
    type Err = ();

    fn from_str(s: &str) -> Result<Self, ()> {
        let mut parts = s.split('.').map(|p| p.parse::<u32>().ok());
        match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => Ok(Self(a, b, c)),
            _ => Err(()),
        }
    }
}

/// One directive in one release: the parts that identify it over time.
#[derive(Debug, Clone)]
pub struct Sighting {
    pub module:     String,
    pub contexts:   BTreeSet<&'static str>,
    pub deprecated: bool,
}

/// The directives of one C file: `(name, sighting)`.
type FileSightings = Vec<(String, Rc<Sighting>)>;

/// Every release, oldest first, and the directives each had.
#[derive(Debug, Default)]
pub struct History {
    pub versions:         Vec<(Version, String)>,
    /// Directive name → sightings, indexed by position in `versions`.
    pub by_name:          BTreeMap<String, Vec<(usize, Rc<Sighting>)>>,
    /// Directives of the newest release, with their files' function bodies.
    pub newest:           Vec<SrcDirective>,
    pub newest_functions: BTreeMap<String, String>,
}

/// Whether two context sets can describe the same directive.
pub fn contexts_overlap(a: &BTreeSet<&'static str>, b: &BTreeSet<&'static str>) -> bool {
    context_overlap(a, b) > 0
}

/// How many contexts `a` and `b` share. `any` (a directive the docs list in every context)
/// shares one with everything.
pub fn context_overlap(a: &BTreeSet<&'static str>, b: &BTreeSet<&'static str>) -> usize {
    if a.contains("any") || b.contains("any") {
        return 1;
    }
    a.intersection(b).count()
}

/// Release versions (`release-X.Y.Z` tags), oldest first.
pub fn release_tags(repo: &Repo) -> Result<Vec<(Version, String)>> {
    let mut versions: Vec<_> = repo
        .tags()?
        .into_iter()
        .filter_map(|tag| Some((tag.strip_prefix("release-")?.parse().ok()?, tag)))
        .collect();
    versions.sort();
    Ok(versions)
}

/// Reads every release of `repo` (an nginx clone). Files are parsed once per distinct blob.
pub fn scan(repo: &mut Repo) -> Result<History> {
    let versions = release_tags(repo)?;
    let mut parsed: HashMap<String, Rc<FileSightings>> = HashMap::new();
    let mut by_name: BTreeMap<String, Vec<(usize, Rc<Sighting>)>> = BTreeMap::new();
    let last = versions.len().saturating_sub(1);
    let mut newest = Vec::new();
    let mut newest_functions = BTreeMap::new();
    let mut newest_values = BTreeMap::new();
    for (idx, (version, tag)) in versions.iter().enumerate() {
        if idx % 50 == 0 {
            eprintln!("  history: {version}");
        }
        for (blob, path) in repo.files(tag, "src")? {
            if !path.ends_with(".c") {
                continue;
            }
            if idx == last {
                let text = repo.blob(&blob)?;
                let file = c_scrape::scrape(&text);
                newest.extend(c_facts::directives_of(&file, &path));
                newest_functions.extend(file.functions);
                newest_values.extend(file.values);
            }
            let sightings = if let Some(s) = parsed.get(&blob) {
                Rc::clone(s)
            } else {
                let list = Rc::new(sightings_of(&repo.blob(&blob)?, &path));
                parsed.insert(blob, Rc::clone(&list));
                list
            };
            for (name, sighting) in sightings.iter() {
                by_name
                    .entry(name.clone())
                    .or_default()
                    .push((idx, Rc::clone(sighting)));
            }
        }
    }
    // Values from an array of another file (`ngx_http_upstream.c` holds those of
    // `proxy_cache_methods`, `fastcgi_ignore_headers`, ...).
    for directive in &mut newest {
        if directive.values.is_none() {
            directive.values = directive
                .post
                .as_ref()
                .and_then(|post| newest_values.get(post))
                .cloned();
        }
    }
    Ok(History {
        versions,
        by_name,
        newest,
        newest_functions,
    })
}

fn sightings_of(text: &str, path: &str) -> FileSightings {
    if !text.contains("ngx_command_t") {
        return Vec::new();
    }
    let file = c_scrape::scrape(text);
    c_facts::directives_of(&file, path)
        .into_iter()
        .map(|d| {
            (
                d.name,
                Rc::new(Sighting {
                    module:     d.module,
                    contexts:   d.contexts,
                    deprecated: d.deprecated.is_some(),
                }),
            )
        })
        .collect()
}

/// When a directive was in nginx.
#[derive(Debug, Clone, Default)]
pub struct Lifetime {
    /// First release of the newest unbroken run of releases that had it.
    pub since:            Option<Version>,
    /// An older release that had it, before a gap, if any.
    pub earliest:         Option<Version>,
    /// First release after the last one that had it, if that isn't the newest release.
    pub removed:          Option<Version>,
    /// First release in which nginx marks it deprecated.
    pub deprecated_since: Option<Version>,
    /// Releases between `earliest` and `since` that don't have it.
    pub gaps:             Vec<Version>,
    /// Contexts and module in the last release that had it.
    pub last:             Option<Rc<Sighting>>,
}

impl History {
    /// The lifetime of directive `name` with contexts overlapping `contexts` (any module, since
    /// directives move between modules).
    pub fn lifetime(&self, name: &str, contexts: &BTreeSet<&'static str>) -> Lifetime {
        self.lifetime_where(name, |s| contexts_overlap(&s.contexts, contexts))
    }

    pub fn lifetime_where(&self, name: &str, matches: impl Fn(&Sighting) -> bool) -> Lifetime {
        let mut present = BTreeSet::new();
        let mut deprecated = BTreeSet::new();
        let mut last = None;
        for (idx, sighting) in self.by_name.get(name).into_iter().flatten() {
            if matches(sighting) {
                present.insert(*idx);
                if sighting.deprecated {
                    deprecated.insert(*idx);
                }
                if last.as_ref().is_none_or(|(l, _)| l <= idx) {
                    last = Some((*idx, Rc::clone(sighting)));
                }
            }
        }
        let version = |idx: usize| self.versions.get(idx).map(|(v, _)| *v);
        let (Some(&first), Some(&final_idx)) = (present.first(), present.last()) else {
            return Lifetime::default();
        };
        // The newest unbroken run of releases. Older sightings before a gap are features
        // backported to a stable branch (sorted before the mainline that got them first) or early
        // directives of the same name, and would make `since` misleading for current versions.
        let mut run_start = final_idx;
        while run_start > 0 && present.contains(&(run_start - 1)) {
            run_start -= 1;
        }
        Lifetime {
            since:            version(run_start),
            earliest:         (first < run_start).then(|| version(first)).flatten(),
            removed:          version(final_idx + 1),
            deprecated_since: deprecated
                .range(run_start..)
                .next()
                .and_then(|&i| version(i)),
            gaps:             (first..run_start)
                .filter(|i| !present.contains(i))
                .filter_map(version)
                .collect(),
            last:             last.map(|(_, s)| s),
        }
    }
}
