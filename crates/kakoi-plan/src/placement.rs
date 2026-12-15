//! The checks on where things are placed, made on the resolved mount items: the places a
//! policy could be rewritten from inside the isolation and the mount items that could be
//! redirected from there (specification section 5.6), and the rules about the work place
//! and the current directory (section 6.5). Pure.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use crate::diagnostic::{Diagnostic, Warning};
use crate::environment::HomeDirectory;
use crate::layers::{Directive, Layer, LayerOrigin};
use crate::mounts::{covering_item, ExpandedPolicy, MountFacts, ResolvedItem, ResolvedMounts};
use crate::policy::{PolicyPath, Variable};
use crate::variables::Variables;

/// The paths specification section 5.6 protects, in the order section 13 reports them:
/// the policy files read (profile first), the configuration directory, the secret files
/// by name, the `path-prepend` entries in merged order, and the shared file place of a
/// run that uses it (specification REQ-462).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ProtectedPaths {
    pub policy_files: Vec<PathBuf>,
    /// Protected whether or not it exists: only its existing prefixes are checked
    /// (specification section 5.6).
    pub config_dir: PathBuf,
    pub secrets: Vec<(String, PathBuf)>,
    pub path_prepend: Vec<PathBuf>,
    /// Protected whether or not it exists, like the configuration directory; nor may a
    /// writable item lie inside it.
    pub shared_files: Option<PathBuf>,
}

impl ProtectedPaths {
    /// Every protected path, in the order section 13 reports them: what the outer layer
    /// looks up for them is what the check reads.
    pub fn paths(&self) -> Vec<&Path> {
        // Taken apart without `..`, so that a protected path added to the struct does not
        // compile until it is looked up too.
        let ProtectedPaths {
            policy_files,
            config_dir,
            secrets,
            path_prepend,
            shared_files,
        } = self;
        policy_files
            .iter()
            .chain(std::iter::once(config_dir))
            .chain(secrets.iter().map(|(_, path)| path))
            .chain(path_prepend)
            .chain(shared_files)
            .map(PathBuf::as_path)
            .collect()
    }
}

/// The protected paths of specification section 5.6 for `expanded` read from `layers`,
/// with `shared_files` left empty: the facts are collected for the shared file place
/// whenever there is one, and the check reads it only when the launch uses it.
pub fn protected_paths(
    expanded: &ExpandedPolicy,
    layers: &[Layer],
    config_dir: &Path,
) -> ProtectedPaths {
    ProtectedPaths {
        policy_files: layers
            .iter()
            .filter_map(|layer| match &layer.origin {
                LayerOrigin::Profile(path) | LayerOrigin::PolicyFile(path) => Some(path.clone()),
                LayerOrigin::BuiltInDefault | LayerOrigin::CommandLine => None,
            })
            .collect(),
        config_dir: config_dir.to_path_buf(),
        secrets: expanded
            .secrets
            .iter()
            .filter_map(|(name, path)| Some((name.clone(), path.path()?.to_path_buf())))
            .collect(),
        path_prepend: expanded
            .path_prepend
            .iter()
            .filter_map(|entry| Some(entry.path.path()?.to_path_buf()))
            .collect(),
        shared_files: None,
    }
}

/// One written mount item by its expanded path, with the form it was written in and the
/// variable that form starts with, if any.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct WrittenItem {
    pub directive: Directive,
    pub origin: LayerOrigin,
    pub written: String,
    pub variable: Option<Variable>,
    pub path: PathBuf,
}

impl WrittenItem {
    /// Whether the item was expanded from a variable derived from the workspace, so that
    /// its resolution inherits what the workspace's resolution referenced (specification
    /// section 5.6).
    fn inherits_from_workspace(&self) -> bool {
        derived_from_workspace(self.variable)
    }
}

/// Whether a path starting with `variable` is derived from the workspace (`${workspace}`,
/// `${worktree}`, `${git_common_dir}`), so that its resolution inherits what the
/// workspace's resolution referenced (specification section 5.6).
fn derived_from_workspace(variable: Option<Variable>) -> bool {
    matches!(
        variable,
        Some(Variable::Workspace | Variable::Worktree | Variable::GitCommonDir)
    )
}

/// The variable a policy path starts with, if any.
fn variable_of(path: &PolicyPath) -> Option<Variable> {
    match path {
        PolicyPath::Variable(variable, _) => Some(*variable),
        PolicyPath::Absolute(_) | PolicyPath::Home(_) => None,
    }
}

/// The paths the rule of specification section 5.6 on written mount items applies to:
/// every written item that expanded to a path (any layer, the command line included), and
/// the `--workspace` path as given. The generated items of section 6.3 are not written,
/// and the current directory standing in for an omitted `--workspace` is not given.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WrittenPaths {
    pub items: Vec<WrittenItem>,
    pub workspace: Option<PathBuf>,
}

pub fn written_paths(expanded: &ExpandedPolicy, workspace: Option<&Path>) -> WrittenPaths {
    WrittenPaths {
        items: expanded
            .mounts
            .iter()
            .filter_map(|item| {
                Some(WrittenItem {
                    directive: item.directive,
                    origin: item.origin.clone(),
                    written: item.written.to_string(),
                    variable: variable_of(&item.written),
                    path: item.path.path()?.to_path_buf(),
                })
            })
            .collect(),
        workspace: workspace.map(Path::to_path_buf),
    }
}

/// The checks of specification section 5.6 on the scan `root`s and the `hide-mounts`
/// `under`s (the roots first, then the `under`s, each in merged order), made before
/// generation against `before_generation`, the written items with the replacement of
/// section 5.4 applied to the written layers alone. An origin is first held to the link
/// rule (`link_inside_writable`): its own resolution must follow no symbolic link inside a
/// writable item, wherever it lands, since removing that link from inside the isolation
/// makes the next start skip the origin and hide nothing under it. Only the origin's own
/// resolution counts there: a reference inherited from the workspace is the workspace's
/// own to fail on. Then the root-item check: an origin whose resolution referenced
/// something inside a writable item must be the mount point of a writable item that lies
/// in a root item, since the origin itself is not mounted, so anything below a mount point
/// could be renamed or re-pointed from inside the isolation, and the next start would walk
/// an empty tree and hide no `.env` or mount. One expanded from a workspace variable
/// inherits what the `--workspace` under check referenced. The link rule's diagnostic wins
/// when both apply. An origin that resolves to nothing is skipped and not at issue.
pub fn check_origins(
    expanded: &ExpandedPolicy,
    before_generation: &ResolvedMounts,
    written: &WrittenPaths,
    variables: &Variables,
    current_dir: &Path,
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    let writable = writable_items(&before_generation.items);
    let workspace = workspace_under_check(written, variables, current_dir);
    let forms = forms_by_real(written, facts, Directive::writes_to_host);
    let roots = root_items(&forms, workspace, &writable, facts);
    let origins = expanded
        .scans
        .iter()
        .map(|scan| ("the scan root", &scan.written, &scan.root))
        .chain(
            expanded
                .hide_mounts
                .iter()
                .map(|hide| ("the `hide-mounts` `under`", &hide.written, &hide.under)),
        );
    for (role, form, expansion) in origins {
        let Some(path) = expansion.path() else {
            continue;
        };
        let Some(real) = facts.real_path(path) else {
            continue;
        };
        if let Some((link, holder)) = link_inside_writable(path, &writable, facts) {
            return Err(Diagnostic::path(format!(
                "{role} `{form}` at {} follows the symbolic link {} inside the `{}` item {}, \
                 so the link could be removed from inside the isolation and the next start \
                 would skip the origin and hide nothing under it",
                path.display(),
                link.display(),
                holder.directive.name(),
                holder.real.display()
            )));
        }
        let inherits = derived_from_workspace(variable_of(form));
        let Some(reference) = referenced_writable(path, inherits, workspace, &writable, facts)
        else {
            continue;
        };
        let anchored = roots.iter().any(|root| real.starts_with(&root.real))
            && writable.iter().any(|item| item.real == real);
        if anchored {
            continue;
        }
        return Err(Diagnostic::path(format!(
            "{role} `{form}` at {} resolves to {} {} but is not the mount point of an `rw` \
             or `rw-file` item that could not itself be redirected; the origin is not \
             mounted, so it could be renamed or re-pointed from inside the isolation and \
             the next start would walk an empty tree",
            path.display(),
            real.display(),
            reference.describe_route()
        )));
    }
    Ok(())
}

/// The written `ro` items, by real path, that could be swapped from inside the isolation:
/// any of whose written forms resolved through something inside a writable item of
/// `before_generation` (the written set), the reference a workspace variable inherits
/// included. The scan of specification section 6.3 stops on a link pointing into one of
/// them, and leaves a link into any other `ro` item visible.
pub fn swappable_ro_items(
    before_generation: &ResolvedMounts,
    written: &WrittenPaths,
    variables: &Variables,
    current_dir: &Path,
    facts: &MountFacts,
) -> Vec<PathBuf> {
    let writable = writable_items(&before_generation.items);
    let workspace = workspace_under_check(written, variables, current_dir);
    let forms = forms_by_real(written, facts, |directive| directive == Directive::Ro);
    before_generation
        .items
        .iter()
        .filter(|item| item.directive == Directive::Ro)
        .filter(|item| {
            forms.for_item(item).any(|form| {
                referenced_writable(
                    &form.path,
                    form.inherits_from_workspace(),
                    workspace,
                    &writable,
                    facts,
                )
                .is_some()
            })
        })
        .map(|item| item.real.clone())
        .collect()
}

/// The writable items (`rw` and `rw-file`) among `items`: the ones whose writes reach the
/// host. An `rw-copy` item is not one. Everything written there stays in the isolation's
/// own tmpfs and is gone with it, so nothing inside one can change what the next start
/// reads: neither a policy file's content, nor the name a path resolves through.
fn writable_items(items: &[ResolvedItem]) -> Vec<&ResolvedItem> {
    items
        .iter()
        .filter(|item| item.directive.writes_to_host())
        .collect()
}

/// The `--workspace` under check, if any: the one given, unless its real path is the
/// current directory, where the process already sits and no redirection can move it
/// (specification section 5.6).
fn workspace_under_check<'a>(
    written: &'a WrittenPaths,
    variables: &Variables,
    current_dir: &Path,
) -> Option<&'a Path> {
    written
        .workspace
        .as_deref()
        .filter(|_| variables.workspace != current_dir)
}

/// Runs the checks in the order of specification section 13 and returns the warnings of
/// a run that may go on.
pub fn check_placement(
    resolved: &ResolvedMounts,
    protected: &ProtectedPaths,
    written: &WrittenPaths,
    variables: &Variables,
    home: &HomeDirectory,
    current_dir: &Path,
    facts: &MountFacts,
) -> Result<Vec<Warning>, Diagnostic> {
    let writable = writable_items(&resolved.items);
    check_protected_paths(protected, &writable, facts)?;
    check_written_paths(
        written,
        &resolved.items,
        &writable,
        variables,
        current_dir,
        facts,
    )?;
    check_fixed_targets(&resolved.items)?;
    check_width(&writable, home)?;
    check_work_place(variables, home)?;
    check_current_dir(&resolved.items, current_dir)?;
    Ok(work_place_warning(&resolved.items, variables)
        .into_iter()
        .collect())
}

/// Specification section 5.6, in the order section 13 reports: the policy files, the
/// configuration directory, the secret files, the `path-prepend` entries, the shared file
/// place.
fn check_protected_paths(
    protected: &ProtectedPaths,
    writable: &[&ResolvedItem],
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    for path in &protected.policy_files {
        check_prefixes(path, "the policy file", writable, facts)?;
    }
    check_prefixes(
        &protected.config_dir,
        "the configuration directory",
        writable,
        facts,
    )?;
    check_nothing_writable_inside(
        &protected.config_dir,
        "the configuration directory",
        "whose profiles and secret files the next start reads",
        writable,
        facts,
    )?;
    // A secret file inside `rw` could be swapped for a link to any host file, whose
    // content the next start would bring into the isolation as a variable.
    for (name, path) in &protected.secrets {
        check_prefixes(
            path,
            &format!("the file of secret `{name}`"),
            writable,
            facts,
        )?;
    }
    for path in &protected.path_prepend {
        check_prefixes(path, "the `path-prepend` entry", writable, facts)?;
    }
    if let Some(place) = &protected.shared_files {
        check_prefixes(place, "the shared file place", writable, facts)?;
        check_nothing_writable_inside(
            place,
            "the shared file place",
            "whose files every run binds read-only",
            writable,
            facts,
        )?;
    }
    Ok(())
}

/// A writable item inside `place` could change from inside the isolation what `holds`
/// says a run takes from there: the shared file place (specification REQ-462) and the
/// configuration directory (REQ-486).
fn check_nothing_writable_inside(
    place: &Path,
    role: &str,
    holds: &str,
    writable: &[&ResolvedItem],
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    let entry = facts.entry(place);
    let real = entry.path().unwrap_or(place);
    match writable
        .iter()
        .find(|item| item.real.starts_with(real) || item.real.starts_with(place))
    {
        Some(item) => Err(Diagnostic::path(format!(
            "the `{}` item {} is inside {role} {}, {holds}, and could change them from \
             inside the isolation",
            item.directive.name(),
            item.real.display(),
            place.display()
        ))),
        None => Ok(()),
    }
}

mod written;
use written::check_written_paths;

/// The first symbolic link the resolution of `path` followed that sits inside a writable
/// item, with that item: what the link rule of specification section 5.6 for a written
/// `hide` and for a scan origin names, since the link is what the user has to change.
fn link_inside_writable<'a>(
    path: &Path,
    writable: &'a [&'a ResolvedItem],
    facts: &'a MountFacts,
) -> Option<(&'a Path, &'a ResolvedItem)> {
    facts.traversed_links(path).iter().find_map(|link| {
        writable
            .iter()
            .find(|holder| link.starts_with(&holder.real))
            .map(|holder| (link.as_path(), *holder))
    })
}

/// The root items of specification section 2: the writable items none of whose written
/// forms (the written writable items resolving to the same real path, section 5.4)
/// referenced anything inside a writable item, the item itself included.
fn root_items<'a>(
    forms: &Forms<'_>,
    workspace: Option<&Path>,
    writable: &'a [&'a ResolvedItem],
    facts: &MountFacts,
) -> Vec<&'a ResolvedItem> {
    writable
        .iter()
        .filter(|item| {
            forms.for_item(item).all(|form| {
                referenced_writable(
                    &form.path,
                    form.inherits_from_workspace(),
                    workspace,
                    writable,
                    facts,
                )
                .is_none()
            })
        })
        .copied()
        .collect()
}

struct Forms<'a>(HashMap<&'a Path, Vec<&'a WrittenItem>>);

impl<'a> Forms<'a> {
    fn for_item(&self, item: &ResolvedItem) -> impl Iterator<Item = &'a WrittenItem> + '_ {
        self.0
            .get(item.real.as_path())
            .into_iter()
            .flatten()
            .copied()
    }
}

fn forms_by_real<'a>(
    written: &'a WrittenPaths,
    facts: &'a MountFacts,
    include: impl Fn(Directive) -> bool,
) -> Forms<'a> {
    let mut forms = HashMap::<_, Vec<_>>::new();
    for item in written.items.iter().filter(|item| include(item.directive)) {
        if let Some(real) = facts.real_path(&item.path) {
            forms.entry(real).or_default().push(item);
        }
    }
    Forms(forms)
}

/// A writable item the resolution of a path under check referenced.
#[derive(Debug, Clone, Copy)]
struct Reference<'a> {
    item: &'a ResolvedItem,
    /// Whether it was inherited from the `--workspace` rather than referenced by the
    /// path's own resolution.
    inherited: bool,
}

impl<'a> Reference<'a> {
    fn own(item: &'a ResolvedItem) -> Self {
        Self {
            item,
            inherited: false,
        }
    }

    /// How the path came to reference the item, for a diagnostic.
    fn describe_route(&self) -> String {
        let through = format!(
            "through the `{}` item {}",
            self.item.directive.name(),
            self.item.real.display()
        );
        if self.inherited {
            format!("and the workspace it was expanded from resolved {through},")
        } else {
            through
        }
    }
}

/// The first writable item that resolving `path` referenced: what its own resolution
/// consulted, or, when `inherits` (the path was expanded from a workspace variable), what
/// the resolution of `workspace` (the `--workspace` under check, if any) consulted
/// (specification section 5.6).
fn referenced_writable<'a>(
    path: &Path,
    inherits: bool,
    workspace: Option<&Path>,
    writable: &'a [&'a ResolvedItem],
    facts: &MountFacts,
) -> Option<Reference<'a>> {
    consulted_writable(path, writable, facts)
        .map(Reference::own)
        .or_else(|| {
            workspace
                .filter(|_| inherits)
                .and_then(|workspace| consulted_writable(workspace, writable, facts))
                .map(|item| Reference {
                    item,
                    inherited: true,
                })
        })
}

/// The first writable item that resolving `given` consulted: one holding a link the
/// resolution followed or a directory it passed through.
fn consulted_writable<'a>(
    given: &Path,
    writable: &'a [&'a ResolvedItem],
    facts: &MountFacts,
) -> Option<&'a ResolvedItem> {
    facts
        .traversed_links(given)
        .iter()
        .chain(facts.visited_directories(given))
        .find_map(|place| writable.iter().find(|item| place.starts_with(&item.real)))
        .copied()
}

/// No item may land where the fixed part of the bwrap arguments mounts (specification
/// sections 5.6 and 14): `/` itself, or `/dev` or `/proc` and anything under them. An
/// `ro` over `/proc` covers the isolation's `/proc` with the host's and shows the host's
/// processes; over `/dev` or `/` the ground of the isolation is gone. Whatever the
/// directive, and whether or not the item referenced anything. The items are in the order
/// of section 6.4, so the first found is the first reported.
fn check_fixed_targets(items: &[ResolvedItem]) -> Result<(), Diagnostic> {
    let fixed = items.iter().find(|item| {
        item.real == Path::new("/")
            || item.real.starts_with("/dev")
            || item.real.starts_with("/proc")
    });
    match fixed {
        Some(item) => Err(Diagnostic::path(format!(
            "the `{}` item `{}` resolves to {}, which is `/`, `/dev`, or `/proc` or lies \
             inside them; the isolation mounts those itself and an item there would cover \
             or break its own view",
            item.directive.name(),
            item.written,
            item.real.display()
        ))),
        None => Ok(()),
    }
}

/// Making the whole home writable is refused from every layer (specification
/// section 5.6).
fn check_width(writable: &[&ResolvedItem], home: &HomeDirectory) -> Result<(), Diagnostic> {
    match writable
        .iter()
        .find(|item| is_or_ancestor_of(&item.real, home.path()))
    {
        Some(item) => Err(Diagnostic::path(format!(
            "the `{}` item {} is `/`, the home directory, or an ancestor of it",
            item.directive.name(),
            item.real.display()
        ))),
        None => Ok(()),
    }
}

/// A worktree or workspace this wide would make the whole home the work place
/// (specification section 6.5); running from an unmanaged home without `--workspace`
/// lands here.
fn check_work_place(variables: &Variables, home: &HomeDirectory) -> Result<(), Diagnostic> {
    for (name, path) in [
        ("worktree", &variables.worktree),
        ("workspace", &variables.workspace),
    ] {
        if is_or_ancestor_of(path, home.path()) {
            return Err(Diagnostic::path(format!(
                "the {name} {} is `/`, the home directory, or an ancestor of it",
                path.display()
            )));
        }
    }
    Ok(())
}

/// The items are in the order they are applied, so the last one containing the current
/// directory is what bwrap would `--chdir` into; a `hide` there has nowhere to go
/// (specification section 6.5).
fn check_current_dir(items: &[ResolvedItem], current_dir: &Path) -> Result<(), Diagnostic> {
    match covering_item(items, current_dir).filter(|item| item.directive == Directive::Hide) {
        Some(item) => Err(Diagnostic::path(format!(
            "the current directory {} is inside the `hide` item {}",
            current_dir.display(),
            item.real.display()
        ))),
        None => Ok(()),
    }
}

/// The warning of specification section 6.5 when no `rw` covers the work place.
fn work_place_warning(items: &[ResolvedItem], variables: &Variables) -> Option<Warning> {
    let covered = items.iter().any(|item| {
        item.directive == Directive::Rw
            && (variables.workspace.starts_with(&item.real)
                || variables.worktree.starts_with(&item.real))
    });
    (!covered).then(|| {
        Warning::new(format!(
            "no `rw` item covers the workspace {} or the worktree {}",
            variables.workspace.display(),
            variables.worktree.display()
        ))
    })
}

/// Resolving `path` must consult nothing inside a writable item (specification section
/// 5.6): every prefix of `path` (itself and each ancestor) that exists must not have its
/// real path inside one, no symbolic link the resolution passes through may itself sit
/// inside one, and no directory the resolution passes through may be inside one. Any of
/// them could be re-pointed or replaced from inside the isolation. The links and
/// directories are not all prefixes of `path`: a link's target may pass through further
/// links, or through a directory it leaves again with `..`.
fn check_prefixes(
    path: &Path,
    role: &str,
    writable: &[&ResolvedItem],
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    for prefix in path.ancestors() {
        let Some(real) = facts.real_path(prefix) else {
            continue;
        };
        if let Some(item) = writable.iter().find(|item| real.starts_with(&item.real)) {
            return Err(Diagnostic::path(format!(
                "{role} {} is inside the `{}` item {} and could be replaced from inside the \
                 isolation",
                path.display(),
                item.directive.name(),
                item.real.display()
            )));
        }
    }
    for link in facts.traversed_links(path) {
        if let Some(item) = writable.iter().find(|item| link.starts_with(&item.real)) {
            return Err(Diagnostic::path(format!(
                "the symbolic link {} on the way to {role} {} is inside the `{}` item {} and \
                 could be re-pointed from inside the isolation",
                link.display(),
                path.display(),
                item.directive.name(),
                item.real.display()
            )));
        }
    }
    for directory in facts.visited_directories(path) {
        if let Some(item) = writable
            .iter()
            .find(|item| directory.starts_with(&item.real))
        {
            return Err(Diagnostic::path(format!(
                "the directory {} on the way to {role} {} is inside the `{}` item {} and its \
                 entries could be replaced from inside the isolation",
                directory.display(),
                path.display(),
                item.directive.name(),
                item.real.display()
            )));
        }
    }
    Ok(())
}

/// Whether `candidate` is `/`, `path`, or an ancestor of `path`. `/` is named on its own so
/// that the rule holds whatever `path` looks like.
fn is_or_ancestor_of(candidate: &Path, path: &Path) -> bool {
    candidate == Path::new("/") || path.ancestors().any(|ancestor| ancestor == candidate)
}
