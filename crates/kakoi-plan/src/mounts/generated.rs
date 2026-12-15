use super::{
    byte_order, check_kinds, policy_sources, real_and_kind, Diagnostic, Directive, ExpandedPolicy,
    ItemOrigin, Layer, LeftVisible, MountFacts, PolicySource, RealEntry, ResolvedItem,
    ResolvedMounts, ScanHit, Variables,
};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};

/// Applies the generated `hide` items of specification section 6.3 to the written items,
/// in the order the section gives: the scan, `hide-mounts`, the secret files, the
/// configuration directory's `secrets/`. A generated item replaces the written item at the
/// same real path (they are all `hide`, so two of them on one path collapse), the order
/// of section 6.4 is restored, and the kinds of section 6.1 are checked. `swappable_ro`
/// names, by real path, the written `ro` items whose resolution referenced something
/// inside a writable item, which the placement rules decided; the scan needs it for a link
/// pointing into an `ro` item.
pub fn generate(
    written: ResolvedMounts,
    expanded: &ExpandedPolicy,
    layers: &[Layer],
    variables: &Variables,
    facts: &MountFacts,
    swappable_ro: &[PathBuf],
) -> Result<ResolvedMounts, Diagnostic> {
    let mut resolved = written;
    let scanned = scan_items(&resolved.items, layers, facts, swappable_ro)?;
    resolved.left_visible = scanned.left_visible;
    let generated = scanned
        .hidden
        .into_iter()
        .chain(hide_mounts_items(expanded, variables, facts)?)
        .chain(secret_items(expanded, variables, facts));
    apply_generated(&mut resolved.items, generated);
    resolved.items.sort_by(|a, b| byte_order(&a.real, &b.real));
    check_kinds(&resolved.items)?;
    Ok(resolved)
}

fn apply_generated(items: &mut Vec<ResolvedItem>, generated: impl Iterator<Item = ResolvedItem>) {
    let mut replacements = HashMap::new();
    for item in generated {
        replacements.insert(item.real.clone(), item);
    }
    if replacements.is_empty() {
        return;
    }
    for item in items.iter_mut() {
        if let Some(replacement) = replacements.remove(&item.real) {
            *item = replacement;
        }
    }
    items.extend(replacements.into_values());
}

/// What the scan of specification section 6.3 makes of its hits.
struct Scanned {
    hidden: Vec<ResolvedItem>,
    left_visible: Vec<LeftVisible>,
}

/// The `hide` items of the scan (specification section 6.3): each hit that is not a
/// directory nor a link to one, nor a policy file that was read. A hit that is a link
/// pointing at or into a written `ro` item is not hidden: hiding it would empty the user's
/// own read-only file. When any `ro` item around the target could be swapped from inside
/// the isolation (`swappable_ro`), the scan could be made to empty something else next
/// time, so the run stops, naming the first such link in byte order whatever order the
/// walk found them in, and the first such `ro` item; otherwise the link is left visible
/// with the reason.
fn scan_items(
    written: &[ResolvedItem],
    layers: &[Layer],
    facts: &MountFacts,
    swappable_ro: &[PathBuf],
) -> Result<Scanned, Diagnostic> {
    let sources = policy_sources(layers, facts);
    let policy_files: HashSet<&Path> = sources.iter().filter_map(PolicySource::path).collect();
    let swappable: HashSet<_> = swappable_ro.iter().map(PathBuf::as_path).collect();
    let mut hits: Vec<&ScanHit> = facts.scan_hits.iter().collect();
    hits.sort_by(|a, b| byte_order(&a.found_at, &b.found_at));
    let mut scanned = Scanned {
        hidden: Vec::new(),
        left_visible: Vec::new(),
    };
    for hit in hits {
        // A directory, or a link whose target is a directory, is not hidden; a link to
        // nothing names nothing to hide.
        let RealEntry::NotDirectory(real) = &hit.target else {
            continue;
        };
        if policy_files.contains(&real.as_path()) {
            continue;
        }
        match read_only_link_target(hit, real, written, &swappable)? {
            Some(ro) => scanned.left_visible.push(LeftVisible {
                link: hit.found_at.clone(),
                reason: format!(
                    "points at {}, inside the `ro` item `{}` at {}, which cannot be swapped \
                     from inside the isolation; hiding it would empty the read-only file",
                    real.display(),
                    ro.written,
                    ro.real.display()
                ),
            }),
            None => scanned.hidden.extend(generated_hide(
                &hit.found_at,
                ItemOrigin::Scan,
                hit.target.clone(),
            )),
        }
    }
    Ok(scanned)
}

fn read_only_link_target<'a>(
    hit: &ScanHit,
    real: &Path,
    written: &'a [ResolvedItem],
    swappable: &HashSet<&Path>,
) -> Result<Option<&'a ResolvedItem>, Diagnostic> {
    if !hit.is_link {
        return Ok(None);
    }
    let mut first = None;
    // A later enclosing `ro` may be swappable even if the first is safe.
    for ro in written
        .iter()
        .filter(|item| item.directive == Directive::Ro && real.starts_with(&item.real))
    {
        if swappable.contains(ro.real.as_path()) {
            return Err(Diagnostic::path(format!(
                "the scan found the symbolic link {} pointing at {}, inside the `ro` item \
                 `{}` at {}, whose resolution passes through a writable item, so the link \
                 and the item could be re-pointed from inside the isolation and the next \
                 start made to empty another file",
                hit.found_at.display(),
                real.display(),
                ro.written,
                ro.real.display()
            )));
        }
        first.get_or_insert(ro);
    }
    Ok(first)
}

/// The `hide` items of `hide-mounts` (specification section 6.3): each mount under an
/// `under` whose file system type is listed, except the places the user chose to work in.
/// With a `hide-mounts` written and no mount list to read, a mount to hide might be there
/// unseen (a `/proc` restricted by another sandbox), so the run does not start.
fn hide_mounts_items(
    expanded: &ExpandedPolicy,
    variables: &Variables,
    facts: &MountFacts,
) -> Result<Vec<ResolvedItem>, Diagnostic> {
    if facts.mount_list_unreadable && !expanded.hide_mounts.is_empty() {
        return Err(Diagnostic::path(
            "`mounts.hide-mounts` is written but the mount list could not be read, so a \
             mount to hide might be missed",
        ));
    }
    // The places the user chose to work in are never hidden by their mount type.
    let work_places = [
        Some(variables.workspace.as_path()),
        Some(variables.worktree.as_path()),
        variables.git_common_dir.as_deref(),
    ];
    let mut generated = Vec::new();
    for hide_mounts in &expanded.hide_mounts {
        let Some(under) = hide_mounts.under.path() else {
            continue;
        };
        let Some(under) = facts.entry(under).path().map(Path::to_path_buf) else {
            continue;
        };
        for mount in &facts.mounts {
            if !mount.target.starts_with(&under)
                || !hide_mounts.fstype.contains(&mount.fstype)
                || work_places.contains(&Some(mount.target.as_path()))
            {
                continue;
            }
            generated.extend(generated_hide(
                &mount.target,
                ItemOrigin::HideMounts,
                facts.entry(&mount.target),
            ));
        }
    }
    Ok(generated)
}

/// The `hide` items of the secrets (specification sections 6.3 and 9): each secret file
/// that exists, then the configuration directory's `secrets/`, hidden so that a secret
/// file the policy does not name cannot be read from inside.
fn secret_items(
    expanded: &ExpandedPolicy,
    variables: &Variables,
    facts: &MountFacts,
) -> Vec<ResolvedItem> {
    let mut generated = Vec::new();
    // A secret file that does not exist is the warning of section 9, not a hide.
    for (name, path) in &expanded.secrets {
        if let Some(path) = path.path() {
            generated.extend(generated_hide(
                path,
                ItemOrigin::SecretFile(name.clone()),
                facts.entry(path),
            ));
        }
    }
    if let Some(config_dir) = &variables.config_dir {
        let config_secrets = config_dir.join("secrets");
        generated.extend(generated_hide(
            &config_secrets,
            ItemOrigin::ConfigSecrets,
            facts.entry(&config_secrets),
        ));
    }
    generated
}

/// A generated `hide` on what exists at `written`; nothing when nothing exists.
fn generated_hide(written: &Path, origin: ItemOrigin, entry: RealEntry) -> Option<ResolvedItem> {
    let (real, kind) = real_and_kind(entry)?;
    Some(ResolvedItem {
        directive: Directive::Hide,
        real,
        kind,
        origin,
        written: written.display().to_string(),
    })
}
