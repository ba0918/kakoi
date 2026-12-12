use super::{
    consulted_writable, forms_by_real, link_inside_writable, referenced_writable, root_items,
    workspace_under_check, Forms, Reference, WrittenItem, WrittenPaths,
};
use crate::diagnostic::Diagnostic;
use crate::layers::Directive;
use crate::mounts::{byte_order, MountFacts, ResolvedItem};
use crate::variables::Variables;
use std::path::Path;

/// The root-item check of specification section 5.6: a written `rw`, `rw-file`, or `hide`
/// item or the `--workspace` whose resolution referenced something inside a writable item
/// must itself resolve inside a root item, since what it referenced could be re-pointed
/// from inside the isolation and the next start would apply the directive to any host
/// path. A written `ro` is exempt: re-pointing or removing it only moves or lifts a
/// read-only place, and what it could newly show is caught by the exposing pairs alone. A
/// written `rw-copy` is exempt for the same reason: it writes nowhere on the host, so
/// re-pointing it only moves a copy, and what a moved copy could newly show is again the
/// exposing pairs' to catch.
/// A written `hide` is first held to the link rule (`check_hide_links`), whose diagnostic
/// wins when both apply. The items are taken in the order of section 6.4, then the
/// workspace. An item that resolves to nothing has nothing to bind. An item that landed is
/// then checked against the written `hide` and `ro` items it would invalidate
/// (`check_replacement`). A
/// `--workspace` whose real path is the current directory is exempt and hands nothing
/// down: the process already sits there, so no redirection can move it.
pub(super) fn check_written_paths(
    written: &WrittenPaths,
    in_force: &[ResolvedItem],
    writable: &[&ResolvedItem],
    variables: &Variables,
    current_dir: &Path,
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    let workspace = workspace_under_check(written, variables, current_dir);
    let forms = forms_by_real(written, facts, Directive::writes_to_host);
    let roots = root_items(&forms, workspace, writable, facts);
    let mut items: Vec<_> = written
        .items
        .iter()
        .enumerate()
        .filter_map(|(index, item)| Some((index, item, facts.real_path(&item.path)?)))
        .collect();
    items.sort_by(|(_, _, a), (_, _, b)| byte_order(a, b));
    for (index, item, real) in items {
        let role = format!(
            "the `{}` item `{}` at {}",
            item.directive.name(),
            item.written,
            item.path.display()
        );
        let reference = referenced_writable(
            &item.path,
            item.inherits_from_workspace(),
            workspace,
            writable,
            facts,
        );
        if item.directive == Directive::Hide {
            check_hide_links(&role, item, writable, facts)?;
        }
        if !matches!(item.directive, Directive::Ro | Directive::RwCopy) {
            check_landing(&role, reference, real, &roots)?;
        }
        let lower = &written.items[..index];
        check_replacement(&role, item, reference, real, lower, in_force, facts)?;
    }
    if let Some(workspace) = workspace {
        let role = format!("the workspace {}", workspace.display());
        let reference = consulted_writable(workspace, writable, facts).map(Reference::own);
        check_landing(&role, reference, &variables.workspace, &roots)?;
        check_workspace_links(workspace, &variables.workspace, &roots, &forms, facts)?;
    }
    Ok(())
}

/// The further rule of specification section 5.6 for a written `hide`: its own resolution
/// must follow no symbolic link that sits inside a writable item, wherever it lands.
/// Removing that link from inside the isolation makes the next start skip the item, and
/// what it hid shows through; a `hide` written as the real path follows no link, and a
/// mount point one level deep cannot be renamed. Only the item's own resolution counts: a
/// reference inherited from the workspace is the workspace's own to fail on.
fn check_hide_links(
    role: &str,
    item: &WrittenItem,
    writable: &[&ResolvedItem],
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    match link_inside_writable(&item.path, writable, facts) {
        Some((link, holder)) => Err(Diagnostic::path(format!(
            "{role} follows the symbolic link {} inside the `{}` item {}, so the link could \
             be removed from inside the isolation and the next start would leave the target \
             unhidden",
            link.display(),
            holder.directive.name(),
            holder.real.display()
        ))),
        None => Ok(()),
    }
}

/// The further rule of specification section 5.6 for a written item that referenced
/// something writable: it must not form an exposing pair with a written `hide` or `ro`
/// item it would invalidate. Landing inside another root item exposes nothing new by
/// itself, but the item invalidates what is at its real path or over it: an identical
/// item of a lower layer by the identity of section 5.4, and one over a proper ancestor
/// by the order of section 6.4, which mounts the narrower item after the wider one
/// whatever their layers. The lower item is the last one of a lower layer with that
/// identity (the items are in layer order, so it is what the replacement of section 5.4
/// leaves there just before this item's layer). The item in force over an ancestor is the
/// one the replacement of every layer, the generated one included, leaves there
/// (`in_force` holds one item per real path), taken at the innermost ancestor that has
/// one; an `rw` there already exposes the place, so it shields whatever it replaced, and a
/// generated `hide` there (the `secrets/` directory, a hidden mount) counts like a written
/// one. A form of the item's own layer at the same identity merges with it (section 5.4)
/// and replaces nothing, so only the lower layers are candidates for the identical item;
/// `lower` holds the written items before this one.
fn check_replacement(
    role: &str,
    item: &WrittenItem,
    reference: Option<Reference>,
    real: &Path,
    lower: &[WrittenItem],
    in_force: &[ResolvedItem],
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    if reference.is_none() {
        return Ok(());
    }
    let identical = lower
        .iter()
        .rev()
        .find(|lower| {
            lower.origin != item.origin
                && facts.real_path(&lower.path).unwrap_or(&lower.path) == real
        })
        .map(|lower| {
            (
                lower.directive,
                lower.written.as_str(),
                lower.path.as_path(),
            )
        });
    let over = real
        .ancestors()
        .skip(1)
        .find_map(|ancestor| in_force.iter().find(|other| other.real == ancestor))
        .map(|other| {
            (
                other.directive,
                other.written.as_str(),
                other.real.as_path(),
            )
        });
    match identical
        .into_iter()
        .chain(over)
        .find(|(directive, _, _)| exposes(item.directive, *directive))
    {
        Some((directive, partner_written, partner_path)) => Err(Diagnostic::path(format!(
            "{role} resolves to {}, which is or lies inside the `{}` item `{}` at {}, so it \
             could be redirected from inside the isolation",
            real.display(),
            directive.name(),
            partner_written,
            partner_path.display()
        ))),
        None => Ok(()),
    }
}

/// The exposing pairs of specification section 5.6: a written item with `item` as its
/// directive invalidating an item with `partner` as its directive makes something newly
/// readable or writable. A `hide` exposes nothing, and `ro` over `ro` shows nothing new.
/// An `rw-copy` reads like `ro`: it shows the host's content, so it empties a `hide`, but
/// over an `ro` it shows the same bytes and writes none of them back. As the partner it is
/// what `rw` and `rw-file` take away: the user asked for a place whose writes end with the
/// run, and a writable item over it lets them through to the host.
fn exposes(item: Directive, partner: Directive) -> bool {
    match item {
        Directive::Rw | Directive::RwFile => {
            matches!(partner, Directive::Hide | Directive::Ro | Directive::RwCopy)
        }
        Directive::Ro | Directive::RwCopy => partner == Directive::Hide,
        Directive::Hide => false,
    }
}

/// The further rule of specification section 5.6 for a `--workspace` under check whose
/// resolution followed a symbolic link: its real path must lie inside a root item none of
/// whose written forms was expanded from the workspace itself. The writable set is derived
/// from the workspace, so a redirected workspace makes the place that was writable before
/// the redirection (the worktree of `rw = ["${worktree}"]`) invisible to the other rules,
/// and a link is the only means of redirection out of a writable item. A literal form
/// merging into the same item as a redirected one does not vouch for it: the item is still
/// the redirected workspace. The first link followed is the one named.
fn check_workspace_links(
    workspace: &Path,
    real: &Path,
    roots: &[&ResolvedItem],
    forms: &Forms<'_>,
    facts: &MountFacts,
) -> Result<(), Diagnostic> {
    let Some(link) = facts.traversed_links(workspace).first() else {
        return Ok(());
    };
    let anchored = roots.iter().any(|root| {
        real.starts_with(&root.real)
            && forms
                .for_item(root)
                .all(|form| !form.inherits_from_workspace())
    });
    if anchored {
        return Ok(());
    }
    Err(Diagnostic::path(format!(
        "the workspace {} resolves to {} through the symbolic link {} but outside every `rw` \
         and `rw-file` item with no form expanded from the workspace itself, so it could be \
         redirected from inside the isolation",
        workspace.display(),
        real.display(),
        link.display()
    )))
}

/// The rule of `check_written_paths` for one path that resolved to `real` and referenced
/// `reference`, if anything writable: `real` must be a root item or inside one.
fn check_landing(
    role: &str,
    reference: Option<Reference>,
    real: &Path,
    roots: &[&ResolvedItem],
) -> Result<(), Diagnostic> {
    let Some(reference) = reference else {
        return Ok(());
    };
    if roots.iter().any(|root| real.starts_with(&root.real)) {
        return Ok(());
    }
    Err(Diagnostic::path(format!(
        "{role} resolves to {} {} but outside every `rw` and `rw-file` item that could \
         not itself be redirected, so it could be redirected from inside the isolation",
        real.display(),
        reference.describe_route()
    )))
}
