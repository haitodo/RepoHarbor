use super::*;
use crate::journal::{Cache, SourceIndex, View};
use crate::managed::Observation;
use sha2::{Digest, Sha256};
use std::collections::BTreeMap;
use std::sync::Arc;

fn observed(
    index: SourceIndex,
    walk: impl FnOnce() -> Result<Tree, String>,
) -> Result<Observation, String> {
    match index {
        SourceIndex::Verified(View { tree, token, delta }) => Ok(Observation {
            tree,
            token: Some(token),
            delta: delta.map(|(base, paths)| (base, (*paths).clone())),
        }),
        index => Ok(Observation {
            tree: Arc::new(walk()?),
            // A writer, link or changing directory prevented a stable journal view.
            // A fresh token makes the caller revalidate even if all metadata matches.
            token: matches!(index, SourceIndex::Uncertain)
                .then(|| uuid::Uuid::new_v4().to_string()),
            delta: None,
        }),
    }
}

pub(crate) fn repo_observation(
    source: &Path,
    dest: &Path,
    excludes: &[String],
    cache: Option<&Cache>,
    dirty: bool,
) -> Result<Observation, String> {
    let patterns = excludes
        .iter()
        .map(|rule| Pattern::new(rule))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let files = git_source_list(source, &patterns, dirty)?;
    let index = cache.map_or(SourceIndex::Unavailable, |cache| {
        // Git membership can change through the index or ignore files outside this root.
        let mut paths: Vec<_> = files.keys().collect();
        paths.sort_unstable();
        let mut hash = Sha256::new();
        let mut directories = HashSet::new();
        for path in paths {
            hash.update(path.as_os_str().as_encoded_bytes());
            hash.update([0]);
            directories.extend(path.ancestors().skip(1));
        }
        cache.source(
            source,
            "ledger-git",
            &format!("{:x}", hash.finalize()),
            true,
            |path, dir| {
                if dir {
                    directories.contains(path)
                } else {
                    files.contains_key(path)
                }
            },
        )
    });
    // Git may retain a spelling that differs from the directory listing on a
    // case-insensitive volume. A listed regular file must never silently drop out
    // of a mirror merely because the journal filter could not map its name.
    let index = match index {
        SourceIndex::Verified(view)
            if files.keys().filter(|p| !view.tree.contains_key(*p)).any(
                |p| match fs::metadata(source.join(p)) {
                    Ok(m) => m.is_file(),
                    Err(e) => !matches!(
                        e.kind(),
                        io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                    ),
                },
            ) =>
        {
            SourceIndex::Uncertain
        }
        other => other,
    };
    let journalled = matches!(index, SourceIndex::Verified(_));
    let mut observation = observed(index, || local_tree_from_selection(source, dest, &files))?;
    if journalled && dirty {
        for (path, _) in files.iter().filter(|(_, modified)| **modified) {
            if let Some(Entry::File { git_dirty, .. }) =
                Arc::make_mut(&mut observation.tree).get_mut(path)
            {
                *git_dirty = true;
            }
        }
    }
    Ok(observation)
}

pub(crate) fn custom_observation(
    target: &CustomBackupTarget,
    dest: &Path,
    excludes: &[String],
    cache: Option<&Cache>,
) -> Result<Observation, String> {
    if !target.is_directory {
        let tree = custom_source_tree(target, dest, excludes, false)?;
        return observe_selected(target, tree, cache);
    }
    let rules: Vec<_> = excludes.iter().chain(&target.custom_excludes).collect();
    let patterns = rules
        .iter()
        .map(|rule| Pattern::new(rule))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| e.to_string())?;
    let policy = serde_json::to_string(&rules).map_err(|e| e.to_string())?;
    let index = cache.map_or(SourceIndex::Unavailable, |cache| {
        cache.source(
            Path::new(&target.path),
            &format!("ledger-folder-{}", target.id),
            &policy,
            false,
            |path, dir| !custom_excluded(path, dir, &patterns),
        )
    });
    observed(index, || custom_source_tree(target, dest, excludes, false))
}

// A selected group may span multiple roots or volumes, and one source may have several output
// names. Each parent tracks just its selected files; expose deltas in output-name coordinates.
fn observe_selected(
    target: &CustomBackupTarget,
    mut tree: Tree,
    cache: Option<&Cache>,
) -> Result<Observation, String> {
    let Some(cache) = cache else {
        return observed(SourceIndex::Unavailable, || Ok(tree));
    };
    let mut groups = BTreeMap::<PathBuf, BTreeMap<PathBuf, Vec<PathBuf>>>::new();
    for (source, output) in target.source_files() {
        let file = source
            .canonicalize()
            .map_err(|e| format!("{}: {e}", source.display()))?;
        let parent = file.parent().ok_or("コピー元の親フォルダがありません。")?;
        let name = file
            .file_name()
            .ok_or("コピー元のファイル名がありません。")?;
        groups
            .entry(parent.to_owned())
            .or_default()
            .entry(name.into())
            .or_default()
            .push(output.into());
    }
    let mut tokens = Vec::new();
    let mut bases = Vec::new();
    let mut changes = HashSet::new();
    for (parent, names) in groups {
        let policy = serde_json::to_string(&names).map_err(|e| e.to_string())?;
        let index = cache.source(
            &parent,
            &format!("ledger-selected-{}", target.id),
            &policy,
            false,
            |path, dir| !dir && names.contains_key(path),
        );
        let index = match index {
            SourceIndex::Verified(view)
                if names.keys().any(|path| !view.tree.contains_key(path)) =>
            {
                SourceIndex::Uncertain
            }
            other => other,
        };
        match index {
            SourceIndex::Verified(view) => {
                for (input, outputs) in &names {
                    let entry = &view.tree[input];
                    for output in outputs {
                        tree.insert(output.clone(), entry.clone());
                    }
                }
                if let Some((base, changed)) = view.delta {
                    bases.push(Some(base));
                    for input in changed.iter() {
                        if let Some(outputs) = names.get(input) {
                            changes.extend(outputs.iter().cloned());
                        }
                    }
                } else {
                    bases.push(Some(view.token.clone()));
                }
                tokens.push(Some(view.token));
            }
            SourceIndex::Uncertain => {
                let token = uuid::Uuid::new_v4().to_string();
                tokens.push(Some(token.clone()));
                bases.push(Some(token));
            }
            SourceIndex::Unavailable => {
                tokens.push(None);
                bases.push(None);
            }
        }
    }
    let encode =
        |values: &[Option<String>]| serde_json::to_string(values).map_err(|e| e.to_string());
    let token = tokens
        .iter()
        .any(Option::is_some)
        .then(|| encode(&tokens))
        .transpose()?;
    let delta = (tokens != bases)
        .then(|| encode(&bases).map(|base| (base, changes)))
        .transpose()?;
    Ok(Observation {
        tree: Arc::new(tree),
        token,
        delta,
    })
}
