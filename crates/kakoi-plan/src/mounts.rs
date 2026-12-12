//! The mount items of the merged policy: the expansion of `~` and the variables
//! (specification section 5.2) and their resolution to real paths against the facts the
//! outer layer collected (sections 5.4 and 6). Pure.

use std::collections::{BTreeMap, HashMap};
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use crate::diagnostic::Diagnostic;
use crate::environment::{HomeDirectory, RealEntry};
use crate::layers::{Directive, Layer, LayerOrigin, Policy, PolicySource};
use crate::policy::{PolicyPath, Variable};
use crate::variables::Variables;

/// A policy path after expansion: a path, or a variable that has no value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Expansion {
    Path(PathBuf),
    Valueless(Variable),
}

impl Expansion {
    /// The expanded path, when the value has one.
    pub fn path(&self) -> Option<&Path> {
        match self {
            Expansion::Path(path) => Some(path),
            Expansion::Valueless(_) => None,
        }
    }
}

/// One written mount item with its path expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedItem {
    pub directive: Directive,
    pub written: PolicyPath,
    pub origin: LayerOrigin,
    pub path: Expansion,
}

/// One path-taking value that is neither a mount item nor a scan or `hide-mounts` entry
/// (an `env.path-prepend` entry), with its path expanded and as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedPath {
    pub written: PolicyPath,
    pub path: Expansion,
}

/// One `mounts.scan` entry with its root expanded; `written` is the root as written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedScan {
    pub written: PolicyPath,
    pub root: Expansion,
    pub names: Vec<String>,
    pub exclude: Vec<String>,
    pub prune: Vec<String>,
}

/// One `mounts.hide-mounts` entry with its `under` expanded; `written` is the `under` as
/// written.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedHideMounts {
    pub written: PolicyPath,
    pub under: Expansion,
    pub fstype: Vec<String>,
}

/// The merged policy with every path-taking value expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExpandedPolicy {
    pub mounts: Vec<ExpandedItem>,
    pub scans: Vec<ExpandedScan>,
    pub hide_mounts: Vec<ExpandedHideMounts>,
    pub secrets: BTreeMap<String, Expansion>,
    pub path_prepend: Vec<ExpandedPath>,
}

/// Expands `~` to the home directory and the variables to their values.
pub fn expand(path: &PolicyPath, variables: &Variables, home: &HomeDirectory) -> Expansion {
    let (base, rest) = match path {
        PolicyPath::Absolute(path) => return Expansion::Path(path.clone()),
        PolicyPath::Home(rest) => (home.path(), rest),
        PolicyPath::Variable(variable, rest) => {
            let value = match variable {
                Variable::Workspace => Some(variables.workspace.as_path()),
                Variable::Worktree => Some(variables.worktree.as_path()),
                Variable::GitCommonDir => variables.git_common_dir.as_deref(),
                Variable::ConfigDir => variables.config_dir.as_deref(),
            };
            match value {
                Some(value) => (value, rest),
                None => return Expansion::Valueless(*variable),
            }
        }
    };
    let mut expanded = base.as_os_str().to_os_string();
    expanded.push(rest);
    Expansion::Path(PathBuf::from(expanded))
}

/// Expands every path-taking value of `policy`.
pub fn expand_policy(
    policy: &Policy,
    variables: &Variables,
    home: &HomeDirectory,
) -> ExpandedPolicy {
    let expand = |path: &PolicyPath| expand(path, variables, home);
    ExpandedPolicy {
        mounts: policy
            .mounts
            .iter()
            .map(|item| ExpandedItem {
                directive: item.directive,
                written: item.path.clone(),
                origin: item.origin.clone(),
                path: expand(&item.path),
            })
            .collect(),
        scans: policy
            .scan
            .iter()
            .map(|scan| ExpandedScan {
                written: scan.root.clone(),
                root: expand(&scan.root),
                names: scan.names.clone(),
                exclude: scan.exclude.clone(),
                prune: scan.prune.clone(),
            })
            .collect(),
        hide_mounts: policy
            .hide_mounts
            .iter()
            .map(|hide_mounts| ExpandedHideMounts {
                written: hide_mounts.under.clone(),
                under: expand(&hide_mounts.under),
                fstype: hide_mounts.fstype.clone(),
            })
            .collect(),
        secrets: policy
            .secrets
            .iter()
            .map(|(name, path)| (name.clone(), expand(path)))
            .collect(),
        path_prepend: policy
            .path_prepend
            .iter()
            .map(|entry| ExpandedPath {
                written: entry.clone(),
                path: expand(entry),
            })
            .collect(),
    }
}

/// One scan the outer layer is asked to walk, with its root as expanded.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanRequest {
    pub root: PathBuf,
    pub names: Vec<String>,
    pub exclude: Vec<String>,
    pub prune: Vec<String>,
}

/// What the outer layer must look up for the mount resolution: the paths whose existence,
/// kind, and real path are needed, the paths whose resolution must report the symbolic
/// links and directories it passes through (the ones specification section 5.6 protects,
/// the written mount items, the scan roots, the `hide-mounts` `under`s, and the given
/// `--workspace`), the scans to walk, and the `under` of each `hide-mounts` (the mount
/// list is read only when there is one).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Candidates {
    pub paths: Vec<PathBuf>,
    pub traversals: Vec<PathBuf>,
    pub scans: Vec<ScanRequest>,
    pub hide_mounts_under: Vec<PathBuf>,
}

impl Candidates {
    /// These candidates with the scans to walk and the `hide-mounts` `under`s of
    /// `expanded` in place of their own.
    pub fn for_generators(self, expanded: &ExpandedPolicy) -> Self {
        let scans = expanded
            .scans
            .iter()
            .filter_map(|scan| match &scan.root {
                Expansion::Path(root) => Some(ScanRequest {
                    root: root.clone(),
                    names: scan.names.clone(),
                    exclude: scan.exclude.clone(),
                    prune: scan.prune.clone(),
                }),
                Expansion::Valueless(_) => None,
            })
            .collect();
        let hide_mounts_under = expanded
            .hide_mounts
            .iter()
            .filter_map(|hide| hide.under.path().map(Path::to_path_buf))
            .collect();
        Self {
            scans,
            hide_mounts_under,
            ..self
        }
    }
    /// These candidates and `paths`, looked up and walked.
    pub fn with_walked(mut self, paths: &[PathBuf]) -> Self {
        self.paths.extend(paths.iter().cloned());
        self.traversals.extend(paths.iter().cloned());
        self.normalized()
    }

    fn normalized(mut self) -> Self {
        self.paths.sort();
        self.paths.dedup();
        self.traversals.sort();
        self.traversals.dedup();
        self
    }
}

/// The candidate paths of `expanded`: every expanded path, plus every prefix (each
/// ancestor and the path itself) of `protected`, the paths specification section 5.6
/// protects, and the configuration directory's `secrets/`. The traversals are those
/// protected paths, the written mount items, the scan roots, the `hide-mounts` `under`s,
/// and `workspace`, the `--workspace` path as given.
pub fn candidates(
    expanded: &ExpandedPolicy,
    protected: &[&Path],
    variables: &Variables,
    workspace: Option<&Path>,
) -> Candidates {
    let mut paths = Vec::new();
    let expanded_paths = expanded
        .mounts
        .iter()
        .map(|item| &item.path)
        .chain(expanded.scans.iter().map(|scan| &scan.root))
        .chain(expanded.hide_mounts.iter().map(|hide| &hide.under))
        .chain(expanded.path_prepend.iter().map(|entry| &entry.path));
    paths.extend(
        expanded_paths
            .filter_map(Expansion::path)
            .map(Path::to_path_buf),
    );
    let mut traversals: Vec<PathBuf> = protected.iter().map(|path| path.to_path_buf()).collect();
    for path in &traversals {
        paths.extend(path.ancestors().map(Path::to_path_buf));
    }
    traversals.extend(
        expanded
            .mounts
            .iter()
            .filter_map(|item| item.path.path())
            .chain(expanded.scans.iter().filter_map(|scan| scan.root.path()))
            .chain(
                expanded
                    .hide_mounts
                    .iter()
                    .filter_map(|hide| hide.under.path()),
            )
            .chain(workspace)
            .map(Path::to_path_buf),
    );
    if let Some(config_dir) = &variables.config_dir {
        paths.push(config_dir.join("secrets"));
    }
    Candidates {
        paths,
        traversals,
        ..Candidates::default()
    }
    .normalized()
    .for_generators(expanded)
}

/// One entry the scan found by name: where it was found, what is behind it, and whether
/// the entry itself is a symbolic link (so that `target` is somewhere else).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanHit {
    pub found_at: PathBuf,
    pub target: RealEntry,
    pub is_link: bool,
}

/// One mount of the host: its mount point and its file system type.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Mount {
    pub target: PathBuf,
    pub fstype: String,
}

/// The facts the outer layer collected for the mount resolution.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct MountFacts {
    /// What exists behind each candidate path, keyed by the expanded path.
    pub paths: BTreeMap<PathBuf, RealEntry>,
    /// The symbolic links passed through while resolving each path specification
    /// section 5.6 protects, keyed by the given path. Each link is named by its own place:
    /// its parent's real path and its name.
    pub links: BTreeMap<PathBuf, Vec<PathBuf>>,
    /// The directories, each by its real path, whose entries were consulted while
    /// resolving each path specification section 5.6 protects, keyed by the given path:
    /// the ones a link target enters and leaves again through `..` included.
    pub directories: BTreeMap<PathBuf, Vec<PathBuf>>,
    /// The target, as written, of each symbolic link a walked resolution passed through,
    /// keyed by the link's own place.
    pub link_targets: BTreeMap<PathBuf, PathBuf>,
    pub scan_hits: Vec<ScanHit>,
    pub mounts: Vec<Mount>,
    /// Whether the mount list was asked for and could not be read (specification
    /// section 6.3): `mounts` is then empty for the wrong reason.
    pub mount_list_unreadable: bool,
}

impl MountFacts {
    pub(crate) fn real_path(&self, path: &Path) -> Option<&Path> {
        self.paths.get(path)?.path()
    }

    /// What exists behind `path`; a path the outer layer did not look up is missing.
    pub fn entry(&self, path: &Path) -> RealEntry {
        self.paths.get(path).cloned().unwrap_or(RealEntry::Missing)
    }

    /// The symbolic links resolving `path` passes through; none for a path the outer
    /// layer did not walk.
    pub fn traversed_links(&self, path: &Path) -> &[PathBuf] {
        self.links.get(path).map_or(&[], Vec::as_slice)
    }

    /// The directories resolving `path` passes through; none for a path the outer layer
    /// did not walk.
    pub fn visited_directories(&self, path: &Path) -> &[PathBuf] {
        self.directories.get(path).map_or(&[], Vec::as_slice)
    }
}

/// Whether a real path is a directory (specification section 6.1).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EntryKind {
    Directory,
    NotDirectory,
}

/// Where a resolved item came from: a written layer, or one of the generators of
/// specification section 6.3.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ItemOrigin {
    Written(LayerOrigin),
    Scan,
    HideMounts,
    /// The file of the secret with this environment variable name.
    SecretFile(String),
    /// The `secrets/` directory of the configuration directory.
    ConfigSecrets,
}

/// A mount item that applies: its real path and what is there.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedItem {
    pub directive: Directive,
    pub real: PathBuf,
    pub kind: EntryKind,
    pub origin: ItemOrigin,
    pub written: String,
}

/// A written mount item that does not apply, with the reason.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedItem {
    pub directive: Directive,
    pub written: String,
    pub origin: LayerOrigin,
    pub reason: String,
}

/// A scan hit the generation step left visible on purpose, with the reason (specification
/// section 6.3): the link found at `link` points into an `ro` item that cannot be swapped
/// from inside the isolation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct LeftVisible {
    pub link: PathBuf,
    pub reason: String,
}

/// Which path-taking value a skipped path came from: a scan `root`, a `hide-mounts`
/// `under`, an `env.path-prepend` entry, a base directory of the "listed" mount mode, or
/// the file the host's resolver configuration points at outside the base.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SkippedRole {
    ScanRoot,
    HideMountsUnder,
    PathPrepend,
    Base,
    ResolverTarget,
}

/// A path-taking value that is not a mount item and was skipped, with the reason
/// (specification section 5.2): a variable without a value, or nothing at the path.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedPath {
    pub role: SkippedRole,
    pub written: String,
    pub reason: String,
}

/// The scan roots, `hide-mounts` `under`s, and `path-prepend` entries of `expanded` that
/// are skipped (specification section 5.2): a variable without a value, or nothing at the
/// expanded path. Each is reported in the plan with its reason, as a mount item would be.
pub fn skipped_paths(expanded: &ExpandedPolicy, facts: &MountFacts) -> Vec<SkippedPath> {
    let values = expanded
        .scans
        .iter()
        .map(|scan| (SkippedRole::ScanRoot, &scan.written, &scan.root))
        .chain(
            expanded
                .hide_mounts
                .iter()
                .map(|hide| (SkippedRole::HideMountsUnder, &hide.written, &hide.under)),
        )
        .chain(
            expanded
                .path_prepend
                .iter()
                .map(|entry| (SkippedRole::PathPrepend, &entry.written, &entry.path)),
        );
    values
        .filter_map(|(role, written, expansion)| {
            let reason = match expansion {
                Expansion::Valueless(variable) => valueless_reason(*variable),
                Expansion::Path(path) if facts.entry(path) == RealEntry::Missing => {
                    "does not exist".to_string()
                }
                Expansion::Path(_) => return None,
            };
            Some(SkippedPath {
                role,
                written: written.to_string(),
                reason,
            })
        })
        .collect()
}

/// The mount items after resolution: the ones that apply, in the order of specification
/// section 6.4, the ones skipped, and the scan hits left visible.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ResolvedMounts {
    pub items: Vec<ResolvedItem>,
    pub skipped: Vec<SkippedItem>,
    pub left_visible: Vec<LeftVisible>,
    /// The `hide` items the "listed" mount mode does not lay, with the reason.
    pub not_shown: Vec<NotShown>,
}

/// A `hide` item, written or generated, that names nothing the "listed" mount mode shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NotShown {
    pub item: ResolvedItem,
    pub reason: String,
}

/// The written mount items resolved to real paths, before the generated items of
/// specification section 6.3 are applied: the identity of section 5.4 within and across
/// the written layers, with the conflicts it finds, and the items that resolve to nothing
/// skipped. The items are in the order of section 6.4. This is the set the checks made
/// before generation (the scan `root` and the `hide-mounts` `under`, section 5.6) look at.
pub fn resolve_written(
    expanded: &ExpandedPolicy,
    facts: &MountFacts,
) -> Result<ResolvedMounts, Diagnostic> {
    let mut resolved = ResolvedMounts::default();
    let mut merged: Vec<Candidate> = Vec::new();
    // The first occurrence determines the position of a skipped item, even
    // when a later layer replaces it.
    let mut positions = HashMap::<&Path, usize>::new();
    // Conflicts are gathered rather than returned at once: the one reported is the first
    // in the order of section 6.4 (specification section 13), not the first written.
    let mut conflicts: Vec<(PathBuf, Diagnostic)> = Vec::new();
    for item in &expanded.mounts {
        let path = match &item.path {
            Expansion::Valueless(variable) => {
                resolved.skipped.push(SkippedItem {
                    directive: item.directive,
                    written: item.written.to_string(),
                    origin: item.origin.clone(),
                    reason: valueless_reason(*variable),
                });
                continue;
            }
            Expansion::Path(path) => path,
        };
        let entry = facts.paths.get(path).unwrap_or(&RealEntry::Missing);
        let key = entry.path().unwrap_or(path);
        let candidate = Candidate {
            directive: item.directive,
            written: item.written.to_string(),
            origin: item.origin.clone(),
            entry: entry.clone(),
        };
        match positions.get(key).map(|&index| &mut merged[index]) {
            Some(existing) if existing.origin != candidate.origin => {
                // Lower layers come first, so a later item is the upper layer replacing.
                *existing = candidate;
            }
            Some(existing) if existing.directive != candidate.directive => {
                let description = format!(
                    "`{}` and `{}` name the same path {} with different directives",
                    existing.written,
                    candidate.written,
                    key.display()
                );
                let diagnostic = match item.origin {
                    LayerOrigin::CommandLine => Diagnostic::usage(description),
                    _ => Diagnostic::policy(description),
                };
                conflicts.push((key.to_path_buf(), diagnostic));
            }
            Some(_) => {}
            None => {
                positions.insert(key, merged.len());
                merged.push(candidate);
            }
        }
    }
    if let Some((_, diagnostic)) = conflicts
        .into_iter()
        .min_by(|(a, _), (b, _)| byte_order(a, b))
    {
        return Err(diagnostic);
    }
    for candidate in merged {
        let Some((real, kind)) = real_and_kind(candidate.entry) else {
            resolved.skipped.push(SkippedItem {
                directive: candidate.directive,
                written: candidate.written,
                origin: candidate.origin,
                reason: "does not exist".to_string(),
            });
            continue;
        };
        resolved.items.push(ResolvedItem {
            directive: candidate.directive,
            real,
            kind,
            origin: ItemOrigin::Written(candidate.origin),
            written: candidate.written,
        });
    }
    resolved.items.sort_by(|a, b| byte_order(&a.real, &b.real));
    Ok(resolved)
}

mod generated;
pub use generated::generate;

/// The real paths of the policy files that were read, for the scan to leave alone. A
/// file that no longer has a real path cannot be hit by the scan anyway.
pub fn policy_sources(layers: &[Layer], facts: &MountFacts) -> Vec<PolicySource> {
    layers
        .iter()
        .filter_map(|layer| match &layer.origin {
            LayerOrigin::Profile(path) | LayerOrigin::PolicyFile(path) => Some(PolicySource::File(
                facts.entry(path).path().unwrap_or(path).to_path_buf(),
            )),
            LayerOrigin::BuiltInDefault => Some(PolicySource::BuiltInDefault),
            LayerOrigin::CommandLine => None,
        })
        .collect()
}

struct Candidate {
    directive: Directive,
    written: String,
    origin: LayerOrigin,
    entry: RealEntry,
}

/// The last of `items` (they are in the order they are applied) whose real path is `path`
/// or one of its ancestors: the item in force at `path` inside the isolation.
pub(crate) fn covering_item<'a>(
    items: &'a [ResolvedItem],
    path: &Path,
) -> Option<&'a ResolvedItem> {
    items.iter().rfind(|item| path.starts_with(&item.real))
}

/// Whether the item in force at `path` hides it.
pub(crate) fn hidden(path: &Path, items: &[ResolvedItem]) -> bool {
    covering_item(items, path).is_some_and(|item| item.directive == Directive::Hide)
}

/// The real path of what exists and whether it is a directory; nothing when nothing exists.
fn real_and_kind(entry: RealEntry) -> Option<(PathBuf, EntryKind)> {
    match entry {
        RealEntry::Missing => None,
        RealEntry::Directory(real) => Some((real, EntryKind::Directory)),
        RealEntry::NotDirectory(real) => Some((real, EntryKind::NotDirectory)),
    }
}

/// Why a path whose variable has no value is skipped.
pub(crate) fn valueless_reason(variable: Variable) -> String {
    format!("`${{{}}}` has no value", variable.name())
}

/// `rw` takes a directory and `rw-file` anything else (specification section 6.1).
fn check_kinds(items: &[ResolvedItem]) -> Result<(), Diagnostic> {
    for item in items {
        match (item.directive, item.kind) {
            (Directive::Rw, EntryKind::NotDirectory) => {
                return Err(Diagnostic::path(format!(
                    "`rw` needs a directory but `{}` is {}; use `rw-file` for a file",
                    item.written,
                    item.real.display()
                )));
            }
            (Directive::RwFile, EntryKind::Directory) => {
                return Err(Diagnostic::path(format!(
                    "`rw-file` takes a file but `{}` is the directory {}",
                    item.written,
                    item.real.display()
                )));
            }
            _ => {}
        }
    }
    Ok(())
}

/// The order of specification section 6.4. An ancestor is a proper prefix of its
/// descendants' bytes, so the byte order of the real path already puts ancestors first and
/// unrelated paths in byte order. `Path`'s own order compares by component and would put
/// `/a/b` before `/a-x`.
pub(crate) fn byte_order(a: &Path, b: &Path) -> std::cmp::Ordering {
    a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes())
}
